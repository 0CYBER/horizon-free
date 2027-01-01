//! What the narrator says of a container screen's slots (`SlotGroup`,
//! `SlotWidget`): each group of slots is one narratable, and speaks of its
//! slot under the mouse or of the focused one.
//! https://mcsrc.dev/2/26.4.1/net/minecraft/client/gui/components/inventory/SlotGroup
use super::{
    screen_info::{SpokenSlot, Tr, slot_group, slot_item, slot_usage, tr},
    *,
};
use horizon_client::{bundle::Contents, widgets};

/// A `Slot.Section` by the end of its `narration.slot_group` key.
/// `CONTAINER`'s group has the screen's title for a name.
type Section = &'static str;
const CONTAINER: Section = "container";

/// `AbstractContainerScreen.getTabOrderGroup`, and `BrewingStandScreen`'s.
fn tab_order(section: Section, brewing: bool) -> i32 {
    match section {
        "equipment" => 1,
        CONTAINER => 2,
        "fuel" if brewing => 3,
        "input" => 4,
        "second_input" => 5,
        "fuel" => 6,
        "result" => 8,
        "inventory" => 10,
        _ => 11,
    }
}

/// `SlotGroup.getGroupNarration`: slot `index`'s column and row where the
/// group's slots fill a grid, else its place among them; none on its own.
fn slot_place(index: usize, slots: &[(f32, f32)], tr: Tr<'_>) -> Option<String> {
    let distinct = |axis: fn(&(f32, f32)) -> f32| {
        let mut all: Vec<f32> = slots.iter().map(axis).collect();
        all.sort_by(f32::total_cmp);
        all.dedup();
        all.len()
    };
    let (columns, rows) = (distinct(|slot| slot.0), distinct(|slot| slot.1));
    let say = |key: &str, numbers: &[usize]| {
        let numbers: Vec<String> = numbers.iter().map(usize::to_string).collect();
        let numbers: Vec<&str> = numbers.iter().map(String::as_str).collect();
        tr(key, &numbers)
    };
    if columns > 1 && rows > 1 && columns * rows == slots.len() {
        let place = [index % columns + 1, columns, index / columns + 1, rows];
        Some(say("narrator.position.grid", &place))
    } else {
        (slots.len() > 1).then(|| say("narrator.position.slot", &[index + 1, slots.len()]))
    }
}

/// `SlotWidget.createNarrationTitle`.
fn slot_title(contents: &str, name: &str, place: Option<&str>, tr: Tr<'_>) -> String {
    match place {
        Some(place) => tr(
            "narration.slot.title.named.located",
            &[contents, name, place],
        ),
        None => tr("narration.slot.title.named", &[contents, name]),
    }
}

/// The open menu's last answer (`Slot.mayPickup`, `Slot.mayPlace`) for the
/// focused slot and for the one under the mouse, with what the slot and the cursor held: asking builds the menu, so it is
/// asked again only when one of them changes.
#[derive(Default)]
pub(super) struct SlotRules([Option<(SlotQuestion, (bool, bool))>; 2]);
type SlotQuestion = (usize, Option<ItemStack>, Option<ItemStack>);

impl Game<'_> {
    /// `Slot.getSection`, and the slot's own name where it has one
    /// (`Slot.getNarrationName`, the end of its key). None for a slot only
    /// Horizon has.
    fn slot_section(&self, slot: usize) -> Option<(Section, Option<&'static str>)> {
        use stations::Kind;
        let kind = self.station.as_ref().map(|station| station.kind);
        Some(match slot {
            0..9 => ("hotbar", None),
            9..36 => ("inventory", None),
            100..109 => ("input", None),
            200 | stations::RESULT => ("result", None),
            300..400 => match (self.container_kind(), slot - 300) {
                (Some(BlockEntity::Furnace(_)), 0) => ("input", Some("ingredient")),
                (Some(BlockEntity::Furnace(_)), 1) => ("fuel", Some("fuel")),
                (Some(BlockEntity::Furnace(_)), _) => ("result", Some("result")),
                (Some(BlockEntity::Brewing(_)), 0..3) => ("result", Some("potion")),
                (Some(BlockEntity::Brewing(_)), 3) => ("input", Some("ingredient")),
                (Some(BlockEntity::Brewing(_)), _) => ("fuel", Some("fuel")),
                (Some(BlockEntity::Crafter(_)), 0..9) => ("input", None),
                (Some(BlockEntity::Crafter(_)), _) => ("result", None),
                _ => (CONTAINER, None),
            },
            560..564 => {
                let name = ["head", "chest", "legs", "feet"][slot - 560];
                ("equipment", Some(name))
            }
            564 => ("equipment", Some("offhand")),
            stations::INPUT..stations::RESULT => {
                let second = slot == stations::INPUT + 1
                    && matches!(kind, Some(Kind::Anvil | Kind::Cartography));
                (if second { "second_input" } else { "input" }, None)
            }
            mount_menu::SADDLE => ("equipment", Some("saddle")),
            mount_menu::ARMOR => {
                let name = if self.mount_wears_carpet() {
                    "carpet"
                } else {
                    "body"
                };
                ("equipment", Some(name))
            }
            _ if slot >= mount_menu::CHEST && self.mount_active() => (CONTAINER, None),
            _ => return None,
        })
    }

    /// Whether the open menu gives up what `slot` holds, and whether `slot`
    /// takes the carried stack.
    fn slot_gives_and_takes(&mut self, slot: usize, hovered: bool) -> (bool, bool) {
        let question = (slot, self.slot_view(slot), self.carried.clone());
        // An anvil's answer also depends on the player's levels.
        let anvil = stations::Kind::Anvil;
        if self.station.as_ref().is_none_or(|s| s.kind != anvil)
            && let Some((asked, answer)) = &self.slot_rules.0[usize::from(hovered)]
            && *asked == question
        {
            return *answer;
        }
        // A crafter's preview is in no menu: it gives and takes nothing.
        let mut answer = (false, false);
        let carried = question.2.clone();
        self.menu_session(|menu, env, to_menu| {
            if let Some(slot) = to_menu(slot) {
                let takes = carried.is_some_and(|stack| menu.slot_holds(env, slot, &stack) > 0);
                answer = (menu.slot_gives(env, slot), takes);
            }
            Some(false)
        });
        self.slot_rules.0[usize::from(hovered)] = Some((question, answer));
        answer
    }

    /// `SlotWidget.createNarrationUsage` (and `CrafterSlotWidget`'s).
    fn slot_usage(&mut self, slot: usize, hovered: bool) -> Option<[String; 2]> {
        if self.spectator() {
            return None;
        }
        let there = self.slot_view(slot);
        if let Some(BlockEntity::Crafter(crafter)) = self.container_kind()
            && (300..309).contains(&slot)
        {
            let usage = |action: &str| {
                ["focused", "hovered"]
                    .map(|by| tr(&format!("narration.crafter_slot.usage.{by}.{action}"), &[]))
            };
            if crafter.disabled[slot - 300] {
                return Some(usage("enable"));
            }
            if there.is_none() && self.carried.is_none() {
                return Some(usage("disable"));
            }
        }
        let (gives, takes) = self.slot_gives_and_takes(slot, hovered);
        let item = |stack: &ItemStack| slot_item(stack.count, &self.stack_hover_name(stack), &tr);
        let bundle = |stack: &ItemStack| Contents::of(self.items(), stack).is_some();
        let store = |stack: &ItemStack, bundle: &ItemStack| {
            let args = [item(stack), self.stack_hover_name(bundle)];
            Some(slot_usage("store", &[&args[0], &args[1]], &tr))
        };
        match (&self.carried, &there) {
            (Some(carried), Some(there)) if bundle(carried) => store(there, carried),
            (Some(carried), Some(there)) if bundle(there) => store(carried, there),
            (None, Some(_)) if gives => Some(slot_usage("pick_up", &[], &tr)),
            (Some(carried), _) if takes => Some(slot_usage("place", &[&item(carried)], &tr)),
            _ => None,
        }
    }

    /// The slots of the open container screen, for the narrator.
    pub(super) fn narrate_slots(&mut self, batch: &HudBatch) {
        if !widgets::narrating() {
            return;
        }
        let mut groups: Vec<(Section, Vec<(usize, (f32, f32))>)> = Vec::new();
        for slot in self.slots() {
            let Some((section, _)) = self.slot_section(slot) else {
                continue;
            };
            let at = (slot, self.slot_position(slot));
            match groups.iter_mut().find(|(name, _)| *name == section) {
                Some((_, slots)) => slots.push(at),
                None => groups.push((section, vec![at])),
            }
        }
        let brewing = matches!(self.container_kind(), Some(BlockEntity::Brewing(_)));
        let origin = self.inventory_origin(batch);
        let cursor = self.cursor.pixel();
        let under_mouse = self.slot_at(batch, cursor.0, cursor.1);
        for (section, slots) in groups {
            let places: Vec<(f32, f32)> = slots.iter().map(|(_, at)| *at).collect();
            let rect = |(x, y): (f32, f32)| [origin.0 + x, origin.1 + y, 16.0, 16.0];
            let hovered = slots
                .iter()
                .position(|(slot, _)| under_mouse == Some(*slot));
            let focused = places
                .iter()
                .position(|at| widgets::narration_focused(rect(*at)));
            let mut speak = |index: usize, hovered: bool| SpokenSlot {
                rect: rect(places[index]),
                ..self.spoken_slot(
                    slots[index].0,
                    section,
                    slot_place(index, &places, &tr),
                    hovered,
                )
            };
            let hovered = hovered.map(|index| speak(index, true));
            let focused = focused.map(|index| speak(index, false));
            let edge = |pick: fn(f32, f32) -> f32, from: f32| {
                let along = places.iter().copied();
                along.fold((from, from), |(x, y), at| (pick(x, at.0), pick(y, at.1)))
            };
            let (left, top) = edge(f32::min, f32::INFINITY);
            let (right, bottom) = edge(f32::max, f32::NEG_INFINITY);
            let group = [
                origin.0 + left - 1.0,
                origin.1 + top - 1.0,
                right - left + 18.0,
                bottom - top + 18.0,
            ];
            slot_group(
                section,
                tab_order(section, brewing),
                group,
                hovered,
                focused,
            );
        }
    }

    fn spoken_slot(
        &mut self,
        slot: usize,
        section: Section,
        place: Option<String>,
        hovered: bool,
    ) -> SpokenSlot {
        let stack = self.slot_view(slot);
        // The usage asks the menu and the hint the mods: not for a silent narrator.
        let speaking = horizon_narrator::status().should_narrate_system();
        let disabled = matches!(self.container_kind(), Some(BlockEntity::Crafter(crafter))
            if (300..309).contains(&slot) && crafter.disabled[slot - 300]);
        let contents = match &stack {
            _ if disabled => tr("narration.crafter_slot.disabled", &[]),
            None => tr("narration.slot.empty", &[]),
            Some(stack) => slot_item(stack.count, &self.stack_hover_name(stack), &tr),
        };
        let own = self.slot_section(slot).and_then(|(_, name)| name);
        let name = match own {
            Some(name) => tr(&format!("narration.slot.name.{name}"), &[]),
            None if section == CONTAINER => {
                let mut title = String::new();
                widgets::screen_mut(|screen| title.clone_from(&screen.title));
                title
            }
            None => tr(&format!("narration.slot_group.{section}"), &[]),
        };
        SpokenSlot {
            rect: [0.0; 4],
            title: slot_title(&contents, &name, place.as_deref(), &tr),
            usage: speaking.then(|| self.slot_usage(slot, hovered)).flatten(),
            hint: stack
                .filter(|_| !hovered && speaking)
                .map(|stack| self.tooltip_from_item(&stack).join(" ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(key: &str, args: &[&str]) -> String {
        format!("{key}({})", args.join(", "))
    }

    /// `SlotGroup.getGroupNarration`: the inventory is a grid; the hotbar and
    /// the armour with the offhand beside it are lists; a lone slot has no place.
    #[test]
    fn a_slot_says_its_cell_in_a_full_grid_and_else_its_place_in_the_group() {
        let grid: Vec<_> = (0..27)
            .map(|i| (8.0 + (i % 9) as f32 * 18.0, 84.0 + (i / 9) as f32 * 18.0))
            .collect();
        let place = |index, slots: &[(f32, f32)]| slot_place(index, slots, &keys);
        assert_eq!(
            place(11, &grid).as_deref(),
            Some("narrator.position.grid(3, 9, 2, 3)")
        );
        assert_eq!(
            place(4, &grid[..9]).as_deref(),
            Some("narrator.position.slot(5, 9)")
        );
        let equipment = [
            (8.0, 8.0),
            (8.0, 26.0),
            (8.0, 44.0),
            (8.0, 62.0),
            (77.0, 62.0),
        ];
        assert_eq!(
            place(4, &equipment).as_deref(),
            Some("narrator.position.slot(5, 5)")
        );
        assert_eq!(place(0, &grid[..1]), None);
    }

    #[test]
    fn a_slots_title_has_its_contents_name_and_place() {
        assert_eq!(
            slot_title("Empty", "Fuel", None, &keys),
            "narration.slot.title.named(Empty, Fuel)"
        );
        assert_eq!(
            slot_title("2 Dirt", "Hotbar", Some("1 out of 9"), &keys),
            "narration.slot.title.named.located(2 Dirt, Hotbar, 1 out of 9)"
        );
    }
}
