//! The F3 screen's layout (26.4 `DebugScreenDisplayer`, `DebugGroup`, `DebugColumn`,
//! `DebugGroupContents`): titled groups of facts and lines in a left and a right column, each
//! group staying in the column it was last drawn in.
use crate::{
    hud_layout::{GuiDraw, PoseOp, fill},
    text::Text,
};

/// Fact names and plain lines: ARGB 0xFFE0E0E0.
const TEXT: u32 = 0xFFE0_E0E0;
/// A fact's text around its values: ARGB 0xFFD0D0D0.
const FACT: u32 = 0xFFD0_D0D0;
const TITLE: u32 = 0xFFFF_FFFF;
/// The background of a group's title: ARGB 0x90303030.
const TITLE_BACKGROUND: u32 = 0x9030_3030;
/// The background of a group's contents: ARGB 0x90505050.
const BACKGROUND: u32 = 0x9050_5050;
/// `DebugFacts.VALUE_STYLE`.
const VALUE: u32 = 0xFF_FFFF;
/// `Font.lineHeight`.
const LINE_HEIGHT: i32 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// `DebugGroups`, and Horizon's own GPU pass groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Priority,
    Help,
    Misc,
    Light,
    LookingAtBlock,
    LookingAtFluid,
    LookingAtEntity,
    Memory,
    Position,
    ChunkRendering,
    PerformanceImpactors,
    SystemSpecs,
    Heightmap,
    ChunkGeneration,
    SpawnCounts,
    ShaderPasses,
    HorizonPasses,
    PassDetail,
}

impl Group {
    /// Empty for a group without a title bar.
    pub fn title(self) -> &'static str {
        match self {
            Group::Help => "Help",
            Group::Light => "Light",
            Group::LookingAtBlock => "Looking At Block",
            Group::LookingAtFluid => "Looking At Fluid",
            Group::LookingAtEntity => "Looking At Entity",
            Group::Memory => "Memory",
            Group::Position => "Position",
            Group::ChunkRendering => "Chunk Rendering",
            Group::PerformanceImpactors => "Performance Impactors",
            Group::SystemSpecs => "System Specs",
            Group::Heightmap => "Heightmap",
            Group::ChunkGeneration => "Chunk Generation",
            Group::SpawnCounts => "Entity Spawn Counts",
            Group::Priority
            | Group::Misc
            | Group::ShaderPasses
            | Group::HorizonPasses
            | Group::PassDetail => "",
        }
    }
    /// The colour of the bar on the screen's edge beside the group, as RGB.
    pub fn accent(self) -> Option<u32> {
        Some(match self {
            Group::Light => 0xFF_FF00,
            Group::LookingAtBlock => 0xCC_00FF,
            Group::LookingAtFluid => 0xFF_CC00,
            Group::LookingAtEntity => 0x00_FFCC,
            Group::Memory => 0xFF_9B00,
            Group::Position => 0xFF_FFFF,
            Group::ChunkRendering => 0xF0_B0F0,
            Group::PerformanceImpactors => 0x00_FF00,
            Group::SystemSpecs => 0xFF_0000,
            Group::Heightmap => 0x00_AAFF,
            Group::ChunkGeneration => 0x99_FF9A,
            Group::SpawnCounts => 0xFF_4444,
            _ => return None,
        })
    }
    /// `DebugGroup.preferredColumn`.
    pub fn preferred(self) -> Option<Side> {
        match self {
            Group::Position => Some(Side::Left),
            Group::Memory | Group::PerformanceImpactors | Group::SystemSpecs => Some(Side::Right),
            _ => None,
        }
    }
}

/// `DebugFact`: the value beside a fact's name, its changing parts in white.
#[derive(Debug, Default)]
pub struct Fact(Text);

impl Fact {
    pub fn text(mut self, text: impl ToString) -> Self {
        self.0.push(Text::literal(text.to_string()));
        self
    }
    pub fn value(self, value: impl ToString) -> Self {
        self.colored(value, VALUE)
    }
    pub fn colored(mut self, value: impl ToString, rgb: u32) -> Self {
        self.0
            .push(Text::literal(value.to_string()).with_color(rgb));
        self
    }
    pub fn result(self) -> Text {
        self.0
    }
}

/// `DebugCustomRenderer`: what a group draws under its lines, from (0, 0).
#[derive(Debug)]
pub struct Widget {
    pub width: i32,
    pub height: i32,
    pub draws: Vec<GuiDraw>,
}

/// `DebugGroupContents`.
#[derive(Debug)]
struct Contents {
    group: Group,
    facts: Vec<(String, Text)>,
    lines: Vec<String>,
    widgets: Vec<Widget>,
}

impl Contents {
    fn new(group: Group) -> Self {
        Self {
            group,
            facts: Vec::new(),
            lines: Vec::new(),
            widgets: Vec::new(),
        }
    }
}

/// What the enabled entries reported (`DebugScreenDisplayer`).
#[derive(Debug)]
pub struct Displayer {
    priority: [Contents; 2],
    groups: Vec<Contents>,
}

impl Default for Displayer {
    fn default() -> Self {
        Self {
            priority: [
                Contents::new(Group::Priority),
                Contents::new(Group::Priority),
            ],
            groups: Vec::new(),
        }
    }
}

impl Displayer {
    /// `addPriorityLine`: to the shorter column, the left one first.
    pub fn priority(&mut self, line: impl Into<String>) {
        let [left, right] = &mut self.priority;
        if left.lines.len() > right.lines.len() {
            right.lines.push(line.into());
        } else {
            left.lines.push(line.into());
        }
    }
    fn group(&mut self, group: Group) -> &mut Contents {
        let index = match self.groups.iter().position(|c| c.group == group) {
            Some(i) => i,
            None => {
                self.groups.push(Contents::new(group));
                self.groups.len() - 1
            }
        };
        &mut self.groups[index]
    }
    /// `addToGroup`.
    pub fn lines(&mut self, group: Group, lines: impl IntoIterator<Item = String>) {
        let mut lines = lines.into_iter().peekable();
        if lines.peek().is_some() {
            self.group(group).lines.extend(lines);
        }
    }
    /// `addFactToGroup`.
    pub fn fact(&mut self, group: Group, name: impl Into<String>, value: Fact) {
        self.group(group).facts.push((name.into(), value.result()));
    }
    /// `addToGroup` with a custom renderer.
    pub fn widget(&mut self, group: Group, widget: Widget) {
        self.group(group).widgets.push(widget);
    }
    /// The facts of `group` as `name: value` strings.
    #[cfg(test)]
    pub fn facts_of(&self, group: Group) -> Vec<String> {
        self.groups
            .iter()
            .filter(|c| c.group == group)
            .flat_map(|c| &c.facts)
            .map(|(name, value)| format!("{name}: {}", value.plain()))
            .collect()
    }
}

/// The two columns' groups as last drawn (`DebugColumn.previousGroups`), and what they were
/// drawn for: another set of entries starts over (`clearColumnCache`).
#[derive(Debug, Default)]
pub struct Columns {
    entries: Option<(u64, bool, bool)>,
    previous: [Vec<Group>; 2],
}

struct Column<'a> {
    side: Side,
    height: i32,
    groups: Vec<Group>,
    measure: &'a dyn Fn(&Text) -> i32,
    width: i32,
}

/// A string as `Font.width(String)` and `extractLines` read it: legacy codes format it.
fn styled(line: &str) -> Text {
    if line.contains('§') {
        Text::legacy(line)
    } else {
        Text::literal(line)
    }
}

fn text(out: &mut Vec<GuiDraw>, text: Text, x: i32, y: i32, color: u32) {
    out.push(GuiDraw::Text {
        text,
        x,
        y,
        color,
        shadow: false,
    });
}

impl Column<'_> {
    /// `DebugGroupContents.extract` under the column's last group, 9 pixels below it.
    fn add(&mut self, c: Contents, out: &mut Vec<GuiDraw>) {
        let measure = self.measure;
        let title = c.group.title();
        let title_width = if title.is_empty() {
            0
        } else {
            measure(&Text::literal(title))
        };
        let lines: Vec<Text> = c.lines.iter().map(|l| styled(l)).collect();
        let names: Vec<i32> = c
            .facts
            .iter()
            .map(|(name, _)| measure(&Text::literal(name.as_str())))
            .collect();
        let name_width = names.iter().copied().max().unwrap_or(0);
        let mut full_width = lines.iter().map(measure).max().unwrap_or(0);
        if title_width + 3 > full_width {
            full_width = title_width + 3;
        }
        for (_, value) in &c.facts {
            full_width = full_width.max(name_width + 5 + measure(value));
        }
        let mut full_height = (c.lines.len() + c.facts.len()) as i32 * LINE_HEIGHT;
        if title_width > 0 {
            full_height += LINE_HEIGHT;
        }
        for widget in &c.widgets {
            full_width = full_width.max(widget.width);
            full_height += widget.height;
        }
        let top = self.height;
        let left = match self.side {
            Side::Left => 3,
            Side::Right => self.width - 3 - full_width,
        };
        let right = left + full_width + 1;
        let mut y = top;
        if title_width > 0 {
            out.push(fill(left - 1, y - 1, right, y + 8, TITLE_BACKGROUND));
            text(out, Text::literal(title), left + 3, y, TITLE);
            y += LINE_HEIGHT;
        }
        out.push(fill(
            left - 1,
            y - 1,
            right,
            top + full_height + 1,
            BACKGROUND,
        ));
        for ((name, value), width) in c.facts.iter().zip(names) {
            text(
                out,
                Text::literal(format!("{name}:")),
                left + (name_width - width),
                y,
                TEXT,
            );
            text(out, value.clone(), left + name_width + 5, y, FACT);
            y += LINE_HEIGHT;
        }
        // Vanilla's background does not grow by this gap.
        if !c.facts.is_empty() && !c.lines.is_empty() {
            y += 2;
        }
        for line in lines {
            if !line.plain().is_empty() {
                text(out, line, left, y, TEXT);
            }
            y += LINE_HEIGHT;
        }
        for widget in c.widgets {
            out.push(GuiDraw::Push(vec![PoseOp::Translate(
                left as f32,
                y as f32,
            )]));
            out.extend(widget.draws);
            out.push(GuiDraw::Pop);
            y += widget.height;
        }
        if let Some(rgb) = c.group.accent() {
            let x = match self.side {
                Side::Left => 0,
                Side::Right => self.width - 1,
            };
            out.push(fill(
                x,
                top - 1,
                x + 1,
                top + full_height + 1,
                0xFF00_0000 | rgb,
            ));
        }
        self.height += full_height + LINE_HEIGHT;
        self.groups.push(c.group);
    }
}

impl Columns {
    /// `clearColumnCache`.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// `DebugScreenOverlay.extractRenderState`'s groups for a screen of `width` by `height`.
    /// `entries` identifies the enabled set: (its version, the overlay open, reduced info).
    pub fn extract(
        &mut self,
        mut displayer: Displayer,
        entries: (u64, bool, bool),
        measure: &dyn Fn(&Text) -> i32,
        width: i32,
        height: i32,
    ) -> Vec<GuiDraw> {
        if self.entries != Some(entries) {
            self.previous = Default::default();
            self.entries = Some(entries);
        }
        // Misc follows the ordinary groups, with Help after it.
        for group in [Group::Misc, Group::Help] {
            if let Some(i) = displayer.groups.iter().position(|c| c.group == group) {
                let contents = displayer.groups.remove(i);
                displayer.groups.push(contents);
            }
        }
        let mut out = Vec::new();
        let mut columns = [Side::Left, Side::Right].map(|side| Column {
            side,
            height: 2,
            groups: Vec::new(),
            measure,
            width,
        });
        for (column, contents) in columns.iter_mut().zip(displayer.priority) {
            if !contents.lines.is_empty() {
                column.add(contents, &mut out);
            }
        }
        let mut groups = displayer.groups;
        // First the groups each column held last time, in that order.
        for (column, previous) in columns.iter_mut().zip(&self.previous) {
            for group in previous {
                if column.height < height
                    && let Some(i) = groups.iter().position(|c| c.group == *group)
                {
                    column.add(groups.remove(i), &mut out);
                }
            }
        }
        // Then the groups that ask for a column.
        let mut rest = Vec::new();
        for c in groups {
            match c.group.preferred().map(|side| &mut columns[side as usize]) {
                Some(column) if column.height < height => column.add(c, &mut out),
                _ => rest.push(c),
            }
        }
        // The rest go to the shorter column; past both columns' ends they are left out.
        for c in rest {
            let [left, right] = &mut columns;
            if left.height < right.height && left.height < height {
                left.add(c, &mut out);
            } else if right.height < height {
                right.add(c, &mut out);
            }
        }
        self.previous = columns.map(|c| c.groups);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Six pixels a character.
    fn measure(t: &Text) -> i32 {
        t.plain().chars().count() as i32 * 6
    }

    /// The text draws as (text, x, y).
    fn texts(draws: &[GuiDraw]) -> Vec<(String, i32, i32)> {
        draws
            .iter()
            .filter_map(|d| match d {
                GuiDraw::Text { text, x, y, .. } => Some((text.plain(), *x, *y)),
                _ => None,
            })
            .collect()
    }

    fn at(draws: &[GuiDraw], line: &str) -> (i32, i32) {
        let found = texts(draws).into_iter().find(|t| t.0 == line);
        found.map(|t| (t.1, t.2)).expect(line)
    }

    #[test]
    fn a_group_lays_out_its_title_facts_and_lines_as_vanilla() {
        let mut d = Displayer::default();
        d.fact(Group::Position, "XYZ", Fact::default().value("1"));
        d.fact(Group::Position, "Block", Fact::default().value("2"));
        d.lines(Group::Position, ["#tag".to_owned()]);
        let draws = Columns::default().extract(d, (0, true, false), &measure, 400, 200);
        assert_eq!(
            texts(&draws),
            [
                ("Position".into(), 6, 2),
                // Names end at the widest one, "Block" (30), values 5 past it.
                ("XYZ:".into(), 15, 11),
                ("1".into(), 38, 11),
                ("Block:".into(), 3, 20),
                ("2".into(), 38, 20),
                // Lines follow facts after a 2 pixel gap.
                ("#tag".into(), 3, 31),
            ]
        );
        // The white edge bar spans the title and the three rows.
        assert!(
            draws.iter().any(
                |d| format!("{d:?}") == format!("{:?}", fill(0, 1, 1, 2 + 36 + 1, 0xFFFF_FFFF))
            )
        );
    }

    #[test]
    fn groups_take_their_preferred_column_then_the_shorter_one_and_stay_there() {
        let report = |looking: bool| {
            let mut d = Displayer::default();
            d.priority("left first");
            d.priority("then right");
            d.lines(Group::Misc, ["misc".to_owned()]);
            if looking {
                d.fact(Group::LookingAtBlock, "Type", Fact::default());
            }
            d.fact(Group::SystemSpecs, "CPU", Fact::default());
            d.fact(Group::Position, "XYZ", Fact::default());
            d
        };
        let mut columns = Columns::default();
        let mut extract = |d: Displayer, version: u64| {
            columns.extract(d, (version, true, false), &measure, 400, 200)
        };
        let before = extract(report(false), 0);
        let side = |draws: &[GuiDraw], line: &str| at(draws, line).0 < 200;
        assert!(side(&before, "left first") && !side(&before, "then right"));
        assert!(side(&before, "Position") && !side(&before, "System Specs"));
        // Both columns are as tall: the right one takes it.
        assert!(!side(&before, "misc"));
        // A group that appears takes what is free; the others keep their places.
        let after = extract(report(true), 0);
        assert!(!side(&after, "misc"));
        assert!(side(&after, "Looking At Block"));
        // Another set of entries lays out from scratch: Misc is placed last.
        let reset = extract(report(true), 1);
        assert!(side(&reset, "misc"));
    }

    #[test]
    fn integrated_server_information_precedes_help_in_the_left_column() {
        let report = || {
            let mut d = Displayer::default();
            d.priority("fps");
            d.fact(Group::Position, "XYZ", Fact::default().value("1 / 2 / 3"));
            // The server entry reports its facts before the overlay adds Help.
            d.fact(Group::Misc, "Server", Fact::default().value("Integrated"));
            d.fact(
                Group::Misc,
                "Packets",
                Fact::default().value("24 tx, 25 rx"),
            );
            d.lines(Group::Help, ["Debug charts".into(), "To edit".into()]);
            // A taller right column leaves room for both groups on the left.
            d.lines(Group::SystemSpecs, (0..12).map(|n| format!("system {n}")));
            d
        };
        let mut columns = Columns::default();
        for entries in [(0, true, false), (0, true, false), (1, true, false)] {
            let draws = columns.extract(report(), entries, &measure, 400, 200);
            let left: Vec<String> = texts(&draws)
                .into_iter()
                .filter(|(_, x, _)| *x < 200)
                .map(|(line, _, _)| line)
                .collect();
            assert_eq!(
                left,
                [
                    "fps",
                    "Position",
                    "XYZ:",
                    "1 / 2 / 3",
                    "Server:",
                    "Integrated",
                    "Packets:",
                    "24 tx, 25 rx",
                    "Help",
                    "Debug charts",
                    "To edit",
                ]
            );
        }
    }

    #[test]
    fn a_full_column_takes_no_more() {
        let mut d = Displayer::default();
        d.lines(Group::Misc, ["one".to_owned()]);
        d.fact(Group::Memory, "Used", Fact::default());
        let draws = Columns::default().extract(d, (0, true, false), &measure, 400, 2);
        assert!(draws.is_empty());
    }
}
