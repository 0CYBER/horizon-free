//! Reapplying a saved attribute list to an existing mob.

use super::{Attr, Attributes, Mob, Modifier, Op, operation, refresh};

/// `Entity.load` keeps the existing instances. The type-specific load
/// (including a slime's size) and then the saved entries can replace their
/// bases. Armor uses its own runtime map.
pub(crate) fn resume_attributes(mob: &mut Mob, resident: &Mob) {
    let Some(old) = resident.extra.attributes.as_ref() else {
        return;
    };
    let mut store = old.clone();
    store.bases.retain(|(a, _)| *a != Attr::Armor);
    store.made.retain(|a| *a != Attr::Armor);
    store.modifiers.retain(|x| x.attr != Attr::Armor);
    store.transient.retain(|x| x.attr != Attr::Armor);
    // Loading the age runs setBaby again.
    store.baby_speed_removed = false;
    for x in &store.transient {
        let modifier =
            horizon_world::attributes::Modifier::new(&x.id, x.amount, operation(x.op)).ok();
        mob.extra.live.keep_transient(x.attr.id(), &x.id, modifier);
    }
    mob.extra.attributes = Some(store);
}

/// An omitted base, or a base set back to its default, still has to
/// contribute the resident modifiers before `LivingEntity.setHealth`.
pub(crate) fn refresh_resident_modifiers(mob: &mut Mob) {
    let Some(s) = mob.extra.attributes.as_deref() else {
        return;
    };
    let refresh_attr = Attr::ALL.map(|attr| {
        attr != Attr::Armor
            && (s.bases.iter().any(|(a, _)| *a == attr)
                || s.modifiers
                    .iter()
                    .chain(&s.transient)
                    .chain(s.previous_operations.as_deref().unwrap_or_default())
                    .any(|x| x.attr == attr))
    });
    for (attr, dirty) in Attr::ALL.into_iter().zip(refresh_attr) {
        if dirty {
            refresh(mob, attr);
        }
    }
}

impl Attributes {
    /// A later write to the same operation replaces that entry by id.
    pub(super) fn replace_operation(&mut self, a: Attr, id: &str, op: Op) {
        if let Some(old) = self.previous_operations.take() {
            let mut entries = old.into_vec();
            entries.retain(|x| x.attr != a || x.id != id || x.op != op);
            self.previous_operations = (!entries.is_empty()).then(|| entries.into_boxed_slice());
        }
    }
}

/// `AttributeInstance.apply` puts a permanent modifier into the map for its
/// operation without first removing the entry in its old operation. In the
/// common case both maps agree and there is no extra storage.
pub(crate) fn apply_modifier(mob: &mut Mob, attr: Attr, id: String, amount: f64, op: Op) {
    if attr != Attr::Armor
        && let Some(s) = mob.extra.attributes.as_mut()
    {
        let same = |x: &Modifier| x.attr == attr && x.id == id;
        let prior = if let Some(i) = s.transient.iter().position(same) {
            mob.extra.live.keep_transient(attr.id(), &id, None);
            Some(s.transient.remove(i))
        } else {
            s.modifiers.iter().find(|x| same(x) && x.op != op).cloned()
        };
        if let Some(old) = prior.filter(|x| x.op != op) {
            let mut entries = s.previous_operations.take().unwrap_or_default().into_vec();
            entries.push(old);
            s.previous_operations = Some(entries.into_boxed_slice());
        }
    }
    super::add_modifier(mob, attr, id, amount, op);
}
