//! Types that cross as a published SDK declared them though the API has another shape now, and
//! the calls the game serves for them. A mod of any SDK keeps its calls that way; the generated
//! host glue calls these in place of the method (`PUBLISHED_FORMS` in the generator's wire/mod.rs).
use crate::parts::{
    DefaultCapabilitiesCapabilityProviders, DefaultCapabilitiesRegistrar, MenusRegistrar,
};
use crate::wire::{Reader, Wire, WireError, Writer, layout_knows};
use std::cell::RefCell;

/// Write the attachment notice in the form this mod received.
pub fn put_attachment(out: &mut Writer, event: &crate::BlockEntityOnLoadEvent) {
    if out.knows(3) {
        out.put(event);
    } else {
        out.put(&crate::published_events::BlockEntityOnLoadEvent {
            id: event.id,
            entity: event.entity,
        });
    }
}

/// Keep the position and level when an older mod hands back the notice.
pub fn take_attachment(
    input: &mut Reader<'_>,
    event: &crate::BlockEntityOnLoadEvent,
) -> Result<crate::BlockEntityOnLoadEvent, WireError> {
    if input.knows(3) {
        return input.take_back(event);
    }
    let old = input.take::<crate::published_events::BlockEntityOnLoadEvent>()?;
    Ok(crate::BlockEntityOnLoadEvent {
        id: old.id,
        entity: old.entity,
        ..*event
    })
}

/// Until c666da0ce8 the controller's only field was its slot, labelled `0`.
/// The newer SDKs share the checked slot-and-id codec unchanged.
pub fn ticket_controller_layout() -> u64 {
    if layout_knows(3) {
        return crate::TicketController::layout(&mut Vec::new());
    }
    use crate::wire::{layout_mix, layout_name};
    layout_mix(
        layout_mix(crate::TicketController::LAYOUT_SEED, layout_name("0")),
        u32::layout(&mut Vec::new()),
    )
}

/// Send a controller in the form this mod received at registration.
pub fn put_ticket_controller(out: &mut Writer, controller: crate::TicketController) {
    if out.knows(3) {
        out.put(&controller);
    } else {
        out.put(&controller.slot());
    }
}

/// Both forms resolve the slot against the host's own controller table.
pub fn take_ticket_controller(
    input: &mut Reader<'_>,
) -> Result<crate::TicketController, WireError> {
    if input.knows(3) {
        return input.take();
    }
    crate::TicketController::from_slot(input.take()?)
        .ok_or(WireError::Invalid("unknown ticket controller"))
}

/// [`crate::ModContainer`] with the `facing` the SDK of c666da0ce8 had in it. A block's facing is
/// [`DefaultCapabilitiesRegistrar::block_container_facing`] now, so a mod of today sends none.
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: it stays as a published SDK had it
pub struct ModContainer {
    pub slots: usize,
    pub faces: [Vec<usize>; 6],
    pub inputs: Vec<usize>,
    pub outputs: Vec<usize>,
    pub menu: Option<String>,
    #[wire(since = 3, absent = None)]
    pub facing: Option<String>,
}

impl From<&crate::ModContainer> for ModContainer {
    fn from(now: &crate::ModContainer) -> Self {
        let now = now.clone();
        Self {
            slots: now.slots,
            faces: now.faces,
            inputs: now.inputs,
            outputs: now.outputs,
            menu: now.menu,
            facing: None,
        }
    }
}

impl From<ModContainer> for crate::ModContainer {
    fn from(sent: ModContainer) -> Self {
        Self {
            slots: sent.slots,
            faces: sent.faces,
            inputs: sent.inputs,
            outputs: sent.outputs,
            menu: sent.menu,
        }
    }
}

/// [`crate::ModEnergyBuffer`] with the `facing` the SDK of c666da0ce8 had in it, now
/// [`DefaultCapabilitiesRegistrar::block_energy_facing`].
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: it stays as a published SDK had it
pub struct ModEnergyBuffer {
    pub capacity: i32,
    pub max_insert: i32,
    pub max_extract: i32,
    pub insert_faces: [bool; 6],
    pub extract_faces: [bool; 6],
    #[wire(since = 3, absent = None)]
    pub facing: Option<String>,
}

impl From<&crate::ModEnergyBuffer> for ModEnergyBuffer {
    fn from(now: &crate::ModEnergyBuffer) -> Self {
        Self {
            capacity: now.capacity,
            max_insert: now.max_insert,
            max_extract: now.max_extract,
            insert_faces: now.insert_faces,
            extract_faces: now.extract_faces,
            facing: None,
        }
    }
}

impl From<ModEnergyBuffer> for crate::ModEnergyBuffer {
    fn from(sent: ModEnergyBuffer) -> Self {
        Self {
            capacity: sent.capacity,
            max_insert: sent.max_insert,
            max_extract: sent.max_extract,
            insert_faces: sent.insert_faces,
            extract_faces: sent.extract_faces,
        }
    }
}

/// `Registrar::block_container` as a wasm mod makes it.
pub fn registrar_block_container(
    registrar: &mut (impl DefaultCapabilitiesRegistrar + ?Sized),
    block: &crate::BlockKey,
    sent: ModContainer,
) {
    let facing = sent.facing.clone();
    registrar.block_container(block, sent.into());
    if let Some(property) = facing {
        registrar.block_container_facing(block, &property);
    }
}

/// `Registrar::block_energy` as a wasm mod makes it.
pub fn registrar_block_energy(
    registrar: &mut (impl DefaultCapabilitiesRegistrar + ?Sized),
    block: &crate::BlockKey,
    sent: ModEnergyBuffer,
) {
    let facing = sent.facing.clone();
    registrar.block_energy(block, sent.into());
    if let Some(property) = facing {
        registrar.block_energy_facing(block, &property);
    }
}

/// `CapabilityProviders::block_container` as a wasm mod asks it.
pub fn capability_providers_block_container(
    providers: &(impl DefaultCapabilitiesCapabilityProviders + ?Sized),
    block: &str,
) -> Option<ModContainer> {
    let mut answer = ModContainer::from(&providers.block_container(block)?);
    answer.facing = providers.block_container_facing(block);
    Some(answer)
}

/// `CapabilityProviders::block_energy` as a wasm mod asks it.
pub fn capability_providers_block_energy(
    providers: &(impl DefaultCapabilitiesCapabilityProviders + ?Sized),
    block: &str,
) -> Option<ModEnergyBuffer> {
    let mut answer = ModEnergyBuffer::from(&providers.block_energy(block)?);
    answer.facing = providers.block_energy_facing(block);
    Some(answer)
}

/// [`crate::PlacementContext`] as the SDK of 7ec3f5b46c had it: the view of a player, whoever
/// places the block.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct PlacementContext {
    pub pos: crate::BlockPos,
    pub hit_pos: crate::BlockPos,
    pub face: crate::Direction,
    pub hit: [f64; 3],
    pub inside: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub sneaking: bool,
    pub item: Option<crate::ItemKey>,
    pub replace_clicked: bool,
}

impl From<&crate::PlacementContext> for PlacementContext {
    fn from(now: &crate::PlacementContext) -> Self {
        Self {
            pos: now.pos,
            hit_pos: now.hit_pos,
            face: now.face,
            hit: now.hit,
            inside: now.inside,
            yaw: now.yaw,
            pitch: now.pitch,
            sneaking: now.sneaking,
            item: now.item,
            replace_clicked: now.replace_clicked,
        }
    }
}

/// One slot of a [`Screen`] as the SDK of c666da0ce8 had it.
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: it stays as a published SDK had it
pub struct ScreenSlot {
    pub position: [f32; 2],
    pub no_item_icon: Option<String>,
}

/// The names a native mod's source gets from the launcher for the types above (`mod-renames.toml`).
/// Aliases, not re-exports: each type keeps the one path every published SDK has for it.
// no wire: only native source names them.
pub type ModContainerWithFacing = ModContainer;
// no wire: as above.
pub type ModEnergyBufferWithFacing = ModEnergyBuffer;

/// [`ScreenSlot`] under its own name at the SDK's root, again as an alias.
pub(crate) mod root_names {
    // no wire: only native source names it.
    pub type ScreenSlot = super::ScreenSlot;
}

/// A [`ScreenSlot`] from wire revision 3 on; the SDKs before sent the position alone.
#[derive(Clone, Debug, Default, PartialEq)]
// no wire: written by hand below, as it crosses in two forms.
// exhaustive: it stays as the published SDKs had it
pub struct ScreenSlotOrPosition(pub ScreenSlot);

impl Wire for ScreenSlotOrPosition {
    const LAYOUT_SEED: u64 = ScreenSlot::LAYOUT_SEED;
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        if layout_knows(3) {
            ScreenSlot::layout(visiting)
        } else {
            <[f32; 2]>::layout(visiting)
        }
    }
    const MIN: usize = <[f32; 2]>::MIN;
    fn put(&self, out: &mut Writer) {
        if out.knows(3) {
            self.0.put(out);
        } else {
            self.0.position.put(out);
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self(if input.knows(3) {
            input.take()?
        } else {
            ScreenSlot {
                position: input.take()?,
                no_item_icon: None,
            }
        }))
    }
}

/// [`crate::Screen`] with the slot icons and equipment slots the SDK of c666da0ce8 had in it, now
/// [`crate::ScreenExtras`].
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: it stays as a published SDK had it
pub struct Screen {
    pub width: f32,
    pub height: f32,
    pub slots: Vec<Option<ScreenSlotOrPosition>>,
    pub inventory_y: f32,
    pub inventory_x: f32,
    // Not a number: a mod from before sends no place at all.
    #[wire(since = 3, absent = f32::NAN)]
    pub armor_x: f32,
    #[wire(since = 3, absent = f32::NAN)]
    pub armor_y: f32,
    #[wire(since = 3, absent = f32::NAN)]
    pub offhand_x: f32,
    #[wire(since = 3, absent = f32::NAN)]
    pub offhand_y: f32,
    pub own_labels: bool,
    pub own_background: bool,
    pub recipe_book: Option<crate::RecipeBookTypeKey>,
    pub recipe_book_toggle: Option<[f32; 2]>,
    /// Whether the armour column and the off-hand slot have no place, which that SDK couldn't say:
    /// whatever it sends, the origin too, is where its mod wants them.
    #[wire(since = 4, absent = [false; 2])]
    pub unplaced: [bool; 2],
}

thread_local! {
    /// What came in the last [`Screen`] a wasm mod answered a screen hook with. The hook's own
    /// type has no place for it, so it waits here for [`answered_screen`].
    static ANSWERED: RefCell<crate::ScreenExtras> = RefCell::default();
}

/// Runs `ask`, which has mods lay out a screen, and gives what an answer had beside the
/// [`crate::Screen`], or none if it had nothing.
pub fn answered_screen<R>(ask: impl FnOnce() -> R) -> (R, Option<crate::ScreenExtras>) {
    ANSWERED.take();
    let answer = ask();
    let extras = ANSWERED.take();
    (
        answer,
        (extras != crate::ScreenExtras::new()).then_some(extras),
    )
}

impl Screen {
    /// The parts today's API has it in.
    fn split(self) -> (crate::Screen, crate::ScreenExtras) {
        let placed = |unplaced: bool, at: [f32; 2]| {
            (!unplaced && !at.iter().all(|at| at.is_nan())).then_some(at)
        };
        let [no_armor, no_offhand] = self.unplaced;
        let mut extras = crate::ScreenExtras::new();
        extras.armor = placed(no_armor, [self.armor_x, self.armor_y]);
        extras.offhand = placed(no_offhand, [self.offhand_x, self.offhand_y]);
        let mut slots = Vec::with_capacity(self.slots.len());
        for (index, slot) in self.slots.into_iter().enumerate() {
            slots.push(slot.map(|ScreenSlotOrPosition(slot)| {
                if let Some(icon) = slot.no_item_icon {
                    extras.slot_icons.resize(index + 1, None);
                    extras.slot_icons[index] = Some(icon);
                }
                slot.position
            }));
        }
        let screen = crate::Screen {
            width: self.width,
            height: self.height,
            slots,
            inventory_y: self.inventory_y,
            inventory_x: self.inventory_x,
            own_labels: self.own_labels,
            own_background: self.own_background,
            recipe_book: self.recipe_book,
            recipe_book_toggle: self.recipe_book_toggle,
        };
        (screen, extras)
    }
}

/// A screen an earlier mod laid out goes to the next one with what came beside it.
impl From<&crate::Screen> for Screen {
    fn from(now: &crate::Screen) -> Self {
        let now = now.clone();
        let extras = ANSWERED.with_borrow(Clone::clone);
        let unplaced = [extras.armor, extras.offhand].map(|at| at.is_none());
        let [armor_x, armor_y] = extras.armor.unwrap_or_default();
        let [offhand_x, offhand_y] = extras.offhand.unwrap_or_default();
        let mut icons = extras.slot_icons.into_iter();
        let slots = now.slots.into_iter().map(|slot| {
            let no_item_icon = icons.next().flatten();
            slot.map(|position| {
                ScreenSlotOrPosition(ScreenSlot {
                    position,
                    no_item_icon,
                })
            })
        });
        Self {
            width: now.width,
            height: now.height,
            slots: slots.collect(),
            inventory_y: now.inventory_y,
            inventory_x: now.inventory_x,
            armor_x,
            armor_y,
            offhand_x,
            offhand_y,
            own_labels: now.own_labels,
            own_background: now.own_background,
            recipe_book: now.recipe_book,
            recipe_book_toggle: now.recipe_book_toggle,
            unplaced,
        }
    }
}

impl From<Screen> for crate::Screen {
    fn from(sent: Screen) -> Self {
        let (screen, extras) = sent.split();
        ANSWERED.set(extras);
        screen
    }
}

/// [`crate::Screen`] as the source of a native mod made with the SDK of c666da0ce8 builds it. The
/// launcher compiles such a mod with this name in the place of `Screen` (`mod-renames.toml`), and
/// `#[horizon_part]` turns what its `screen` hook answers into today's type.
#[derive(Clone, Debug, Default, PartialEq)]
// no wire: only native source names it; a wasm mod's screen crosses as `Screen` above.
// exhaustive: it stays as a published SDK had it
pub struct ScreenWithSlots {
    pub width: f32,
    pub height: f32,
    pub slots: Vec<Option<ScreenSlot>>,
    pub inventory_y: f32,
    pub inventory_x: f32,
    pub armor_x: f32,
    pub armor_y: f32,
    pub offhand_x: f32,
    pub offhand_y: f32,
    pub own_labels: bool,
    pub own_background: bool,
    pub recipe_book: Option<crate::RecipeBookTypeKey>,
    pub recipe_book_toggle: Option<[f32; 2]>,
}

impl From<ScreenWithSlots> for Screen {
    fn from(sent: ScreenWithSlots) -> Self {
        Self {
            width: sent.width,
            height: sent.height,
            slots: sent
                .slots
                .into_iter()
                .map(|slot| slot.map(ScreenSlotOrPosition))
                .collect(),
            inventory_y: sent.inventory_y,
            inventory_x: sent.inventory_x,
            armor_x: sent.armor_x,
            armor_y: sent.armor_y,
            offhand_x: sent.offhand_x,
            offhand_y: sent.offhand_y,
            own_labels: sent.own_labels,
            own_background: sent.own_background,
            recipe_book: sent.recipe_book,
            recipe_book_toggle: sent.recipe_book_toggle,
            unplaced: [false; 2],
        }
    }
}

impl From<ScreenWithSlots> for crate::Screen {
    fn from(sent: ScreenWithSlots) -> Self {
        Screen::from(sent).into()
    }
}

/// `Registrar::menu_recipe_book` as a wasm mod makes it.
pub fn registrar_menu_recipe_book(
    registrar: &mut (impl MenusRegistrar + ?Sized),
    menu: &str,
    book: &crate::RecipeBookTypeKey,
    recipe_type: &str,
    layout: crate::RecipeBookLayout,
    sent: Screen,
) -> Result<(), String> {
    let (screen, extras) = sent.split();
    registrar.menu_recipe_book(menu, book, recipe_type, layout, screen)?;
    if extras != crate::ScreenExtras::new() {
        registrar.menu_screen_extras(menu, extras);
    }
    Ok(())
}

/// The calls of [`crate::Registrar`] a native mod's source made with an earlier SDK, under
/// names of their own: the launcher writes them for the old ones (`mod-renames.toml`).
impl dyn crate::Registrar + '_ {
    // hidden: only source the launcher renamed names it (`mod-renames.toml`)
    #[doc(hidden)]
    pub fn block_container_with_facing(&mut self, block: &crate::BlockKey, sent: ModContainer) {
        registrar_block_container(self, block, sent);
    }
    // hidden: only source the launcher renamed names it (`mod-renames.toml`)
    #[doc(hidden)]
    pub fn block_energy_with_facing(&mut self, block: &crate::BlockKey, sent: ModEnergyBuffer) {
        registrar_block_energy(self, block, sent);
    }
    // hidden: only source the launcher renamed names it (`mod-renames.toml`)
    #[doc(hidden)]
    pub fn menu_recipe_book_with_slots(
        &mut self,
        menu: &str,
        book: &crate::RecipeBookTypeKey,
        recipe_type: &str,
        layout: crate::RecipeBookLayout,
        sent: ScreenWithSlots,
    ) -> Result<(), String> {
        registrar_menu_recipe_book(self, menu, book, recipe_type, layout, sent.into())
    }
}
