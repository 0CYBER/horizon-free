//! Hook events as a published SDK declared them, where the API's own has more: the generated call
//! table hashes them for the mods of that SDK (`GROWN` in the generator's wire/older_events.rs).

/// [`crate::LivingHealEvent`] up to the SDK of c666da0ce8, before it lent a view of the entity.
/// Its bytes are the ones today's event crosses in, as the view is no part of them.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) struct LivingHealEvent {
    pub(crate) entity: u32,
    pub(crate) amount: f32,
    pub(crate) cancelled: bool,
}

/// Before the level and position were supplied the attachment notice
/// carried only the type and the attached block entity.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) struct BlockEntityOnLoadEvent {
    pub(crate) id: crate::BlockEntityTypeKey,
    pub(crate) entity: crate::BlockEntityRef,
}

/// A batch or a persistent group used to answer `Translucent` last.
/// `TerrainRefused` took over that refusal *and* moved ahead of the range
/// and capacity checks, so translating just the name would swap the tags.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) enum InstanceError {
    Model(crate::ModelError),
    NonFinite,
    InvalidLight,
    CapacityExceeded,
    Translucent,
}

impl From<&crate::InstanceError> for InstanceError {
    fn from(error: &crate::InstanceError) -> Self {
        use crate::InstanceError as Now;
        match *error {
            Now::Model(error) => Self::Model(error),
            Now::NonFinite => Self::NonFinite,
            Now::InvalidLight => Self::InvalidLight,
            Now::CapacityExceeded => Self::CapacityExceeded,
            Now::TerrainRefused => Self::Translucent,
        }
    }
}

impl From<InstanceError> for crate::InstanceError {
    fn from(error: InstanceError) -> Self {
        match error {
            InstanceError::Model(error) => Self::Model(error),
            InstanceError::NonFinite => Self::NonFinite,
            InstanceError::InvalidLight => Self::InvalidLight,
            InstanceError::CapacityExceeded => Self::CapacityExceeded,
            InstanceError::Translucent => Self::TerrainRefused,
        }
    }
}

#[derive(horizon_mod_api_macros::Wire)]
pub(crate) enum GroupError {
    Stale,
    Model(crate::ModelError),
    NonFinite,
    InvalidLight,
    OutOfRange,
    CapacityExceeded,
    Translucent,
}

impl From<&crate::GroupError> for GroupError {
    fn from(error: &crate::GroupError) -> Self {
        use crate::GroupError as Now;
        match *error {
            Now::Stale => Self::Stale,
            Now::Model(error) => Self::Model(error),
            Now::NonFinite => Self::NonFinite,
            Now::InvalidLight => Self::InvalidLight,
            Now::OutOfRange => Self::OutOfRange,
            Now::CapacityExceeded => Self::CapacityExceeded,
            Now::TerrainRefused => Self::Translucent,
        }
    }
}

impl From<GroupError> for crate::GroupError {
    fn from(error: GroupError) -> Self {
        match error {
            GroupError::Stale => Self::Stale,
            GroupError::Model(error) => Self::Model(error),
            GroupError::NonFinite => Self::NonFinite,
            GroupError::InvalidLight => Self::InvalidLight,
            GroupError::OutOfRange => Self::OutOfRange,
            GroupError::CapacityExceeded => Self::CapacityExceeded,
            GroupError::Translucent => Self::TerrainRefused,
        }
    }
}

/// Up to the SDK of 7ec3f5b46c a special model part always drew a resource
/// model. That SDK was the first to include the display transform.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) struct SpecialModelPart {
    model: String,
    transform: [f32; 12],
    tints: Vec<u32>,
    #[wire(since = 2, absent = None)]
    item_transform: Option<crate::ItemModelTransform>,
}

impl TryFrom<&crate::SpecialModelPart> for SpecialModelPart {
    type Error = ();

    fn try_from(part: &crate::SpecialModelPart) -> Result<Self, ()> {
        let crate::SpecialPartContent::Model(model) = &part.content else {
            return Err(());
        };
        if part.quads.is_some() {
            return Err(());
        }
        Ok(Self {
            model: model.clone(),
            transform: part.transform,
            tints: part.tints.clone(),
            item_transform: part.item_transform,
        })
    }
}

impl From<SpecialModelPart> for crate::SpecialModelPart {
    fn from(part: SpecialModelPart) -> Self {
        Self {
            content: crate::SpecialPartContent::Model(part.model),
            transform: part.transform,
            tints: part.tints,
            item_transform: part.item_transform,
            quads: None,
        }
    }
}

/// Before the recipe panel had fluid and extra wells every slot had an
/// item. A click without one has no corresponding event for these mods.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) enum PanelEvent {
    Clicked {
        index: u32,
        right: bool,
    },
    Search(String),
    Key {
        key: String,
        stack: crate::Stack,
    },
    SlotClicked {
        recipe: u32,
        slot: u32,
        stack: crate::Stack,
        right: bool,
    },
    Action(u32),
    Page(u32),
    Back,
    Tab(u32),
}

impl TryFrom<&crate::PanelEvent> for PanelEvent {
    type Error = ();

    fn try_from(event: &crate::PanelEvent) -> Result<Self, ()> {
        use crate::PanelEvent as Now;
        Ok(match event.clone() {
            Now::Clicked { index, right } => Self::Clicked { index, right },
            Now::Search(text) => Self::Search(text),
            Now::Key { key, stack } => Self::Key { key, stack },
            Now::SlotClicked {
                recipe,
                slot,
                stack,
                right,
            } => Self::SlotClicked {
                recipe,
                slot,
                stack: stack.ok_or(())?,
                right,
            },
            Now::Action(index) => Self::Action(index),
            Now::Page(index) => Self::Page(index),
            Now::Back => Self::Back,
            Now::Tab(index) => Self::Tab(index),
            Now::KeyOverFluid { .. } => return Err(()),
        })
    }
}

impl From<PanelEvent> for crate::PanelEvent {
    fn from(event: PanelEvent) -> Self {
        match event {
            PanelEvent::Clicked { index, right } => Self::Clicked { index, right },
            PanelEvent::Search(text) => Self::Search(text),
            PanelEvent::Key { key, stack } => Self::Key { key, stack },
            PanelEvent::SlotClicked {
                recipe,
                slot,
                stack,
                right,
            } => Self::SlotClicked {
                recipe,
                slot,
                stack: Some(stack),
                right,
            },
            PanelEvent::Action(index) => Self::Action(index),
            PanelEvent::Page(index) => Self::Page(index),
            PanelEvent::Back => Self::Back,
            PanelEvent::Tab(index) => Self::Tab(index),
        }
    }
}
