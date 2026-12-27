//! [`MobSlot`]: a mob a list hands out.
use super::Mob;

/// A mob a list hands out: the list's own, or a borrow of one in a larger list (a group of the
/// server's parallel mob loop, `game/mob_islands.rs`, works on its mobs in place).
pub trait MobSlot {
    fn mob(&self) -> &Mob;
    fn mob_mut(&mut self) -> &mut Mob;
}
impl MobSlot for Mob {
    #[inline]
    fn mob(&self) -> &Mob {
        self
    }
    #[inline]
    fn mob_mut(&mut self) -> &mut Mob {
        self
    }
}
impl MobSlot for &mut Mob {
    #[inline]
    fn mob(&self) -> &Mob {
        self
    }
    #[inline]
    fn mob_mut(&mut self) -> &mut Mob {
        self
    }
}

/// The place of the mob with this id, as `mobs.iter().position(|m| m.id == id)`, without reading
/// every mob before it.
pub fn position_by_id(mobs: &[Mob], id: u32) -> Option<usize> {
    position_by(mobs, |m| m.id, id)
}
/// Ids are unique, and a list is in join order, which is almost always id order: a binary search
/// finds the entry, and a list that is out of order is walked.
fn position_by<T>(items: &[T], id_of: impl Fn(&T) -> u32, id: u32) -> Option<usize> {
    let guess = items.partition_point(|item| id_of(item) < id);
    if items.get(guess).is_some_and(|item| id_of(item) == id) {
        return Some(guess);
    }
    items.iter().position(|item| id_of(item) == id)
}

/// A list of mobs that can be searched and edited in place without reordering.
pub trait MobSlots {
    fn iter_mobs(&self) -> impl Iterator<Item = &Mob>;
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob>;
}
impl<M: MobSlot> MobSlots for [M] {
    #[inline]
    fn iter_mobs(&self) -> impl Iterator<Item = &Mob> {
        self.iter().map(MobSlot::mob)
    }
    #[inline]
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob> {
        self.iter_mut()
            .find(|m| m.mob().id == id)
            .map(MobSlot::mob_mut)
    }
}
impl<M: MobSlot> MobSlots for Vec<M> {
    #[inline]
    fn iter_mobs(&self) -> impl Iterator<Item = &Mob> {
        self.as_slice().iter_mobs()
    }
    #[inline]
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob> {
        self.as_mut_slice().mob_by_id_mut(id)
    }
}
impl MobSlots for crate::join_seq::JoinList<Mob> {
    #[inline]
    fn iter_mobs(&self) -> impl Iterator<Item = &Mob> {
        self.iter()
    }
    #[inline]
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob> {
        let at = position_by_id(self, id)?;
        self.get_mut(at)
    }
}

#[cfg(test)]
mod tests {
    use super::position_by;

    /// In id order or not, an id is found where a walk through the list finds it.
    #[test]
    fn an_id_is_found_in_any_order() {
        for ids in [
            &[][..],
            &[4],
            &[1, 3, 4, 9, 12],
            &[7, 3, 12, 1, 9],
            &[9, 1, 2, 3],
        ] {
            for id in 0..14 {
                let walked = ids.iter().position(|&i| i == id);
                assert_eq!(position_by(ids, |&i| i, id), walked, "{id} in {ids:?}");
            }
        }
    }
}
