//! StructureTemplate keeps a copy of each entity's saved compound. The
//! entity list can contain equal records or several entries without UUIDs,
//! so each wrapper owns its own history until placement.
use super::{Compound, CustomOrder, JavaString, Limits, Order, Tag, WriteOrder, get_map};
use crate::entity_nbt::EntityData;
use horizon_core::nbt::SavedOrder;

#[derive(Clone, Default)]
pub struct TemplateOrder(Vec<Entry>);

#[derive(Clone)]
struct Entry(Option<SavedOrder>);

impl TemplateOrder {
    /// StructureTemplate.fillEntityList copies the result of Entity.save.
    pub fn capture(&mut self, tag: &Tag, data: &EntityData) {
        let source = CustomOrder::new(
            tag,
            &Order::Entity,
            data,
            &mut 0,
            Limits::templates().max_depth,
        );
        self.0
            .push(Entry(Some(SavedOrder::copied_from(tag, &source))));
    }

    /// StructureTemplate.loadFrom keeps the compound it just read. Retain
    /// the original indices for rewriting malformed entries while skipping
    /// entries without a compound when matching the placement list.
    pub fn loaded(template: &Tag, entities: &SavedOrder) -> Self {
        let Some(Tag::List(entries)) = template.get("entities") else {
            return Self::default();
        };
        let key = JavaString::from("nbt");
        Self(
            entries
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    Entry(
                        matches!(entry.get("nbt"), Some(Tag::Compound(_)))
                            .then(|| entities.item(i).child(&key).clone()),
                    )
                })
                .collect(),
        )
    }

    /// StructureTemplate.placeEntities copies each stored compound, then
    /// createEntityIgnoreException calls EntityType.create. That loads only
    /// the root. The ordinary chunk loader would recursively spawn riders.
    pub fn placed(&self, entities: Vec<Compound>) -> impl Iterator<Item = (Tag, EntityData)> {
        let mut orders = self.0.iter().filter_map(|entry| entry.0.as_ref());
        entities.into_iter().filter_map(move |mut entity| {
            let order = orders.next();
            if !matches!(get_map(&entity, "id"), Some(Tag::String(_))) {
                return None;
            }
            entity.remove(&"Passengers".into());
            let tag = Tag::Compound(entity);
            let mut data = EntityData::default();
            if let Some(order) = order {
                data.capture_tree(&tag, order);
            }
            Some((tag, data.copy_payloads()))
        })
    }
}

impl WriteOrder for TemplateOrder {
    fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
        Order::Fields("blocks palette palettes entities size DataVersion").entries(values)
    }
    fn field(&self, name: &JavaString) -> Option<&dyn WriteOrder> {
        name.0
            .iter()
            .copied()
            .eq("entities".encode_utf16())
            .then_some(self)
    }
    fn element(&self, index: usize) -> Option<&dyn WriteOrder> {
        self.0.get(index).map(|entry| entry as &dyn WriteOrder)
    }
}

impl WriteOrder for Entry {
    fn entries<'a>(&self, values: &'a Compound) -> Vec<(&'a JavaString, &'a Tag)> {
        Order::Fields("pos blockPos nbt").entries(values)
    }
    fn field(&self, name: &JavaString) -> Option<&dyn WriteOrder> {
        if name.0.iter().copied().eq("nbt".encode_utf16()) {
            return Some(self.0.as_ref()?);
        }
        None
    }
    fn element(&self, _: usize) -> Option<&dyn WriteOrder> {
        None
    }
}
