//! A villager's or wandering trader's trades: `ClientboundMerchantOffersPacket`.
use crate::{
    Error, Result,
    adapter::{ids, pinned_ids::item::BARRIER},
    buf::{Bool, Codec, Reader, VarInt, Writer},
    item::{Component, Slot, Stack},
    packet,
};

/// ItemCost.STREAM_CODEC: item, count, then the exact component predicate
/// (a list of typed component values, with no patch removal count).
#[derive(Clone, Debug, PartialEq)]
pub struct NetCost {
    pub item: i32,
    pub count: i32,
    pub components: Vec<(i32, Component)>,
}
impl From<Stack> for NetCost {
    fn from(stack: Stack) -> Self {
        Self {
            item: stack.item,
            count: stack.count,
            components: stack.added,
        }
    }
}
impl From<NetCost> for Stack {
    fn from(cost: NetCost) -> Self {
        Self {
            item: cost.item,
            count: cost.count,
            added: cost.components,
            removed: Vec::new(),
            wire: Default::default(),
        }
    }
}
/// MerchantOffer.STREAM_CODEC.
#[derive(Clone, Debug, PartialEq)]
pub struct NetOffer {
    pub cost_a: NetCost,
    pub result: Stack,
    pub cost_b: Option<NetCost>,
    pub out_of_stock: bool,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    pub special_price: i32,
    pub price_multiplier: f32,
    pub demand: i32,
}
pub struct Offers;
impl Codec<Vec<NetOffer>> for Offers {
    fn read(r: &mut Reader) -> Result<Vec<NetOffer>> {
        fn cost(r: &mut Reader) -> Result<NetCost> {
            // As every stack read maps its item (see `read_stack`), a cost's item is renumbered for
            // the pinned version while an older server's packet is read, and its components are read
            // as a stack's added components are.
            let item = ids::item(r.varint()?);
            let count = r.varint()?;
            let n = r.count_of::<(i32, Component)>(r.remaining())?;
            let mut components = Vec::with_capacity(r.initial_capacity(n));
            for _ in 0..n {
                let raw = r.varint()?;
                if let Some((kind, value, _)) = crate::item::read_added(raw, r)? {
                    Reader::grow_charged(&mut components, n);
                    components.push((kind, value));
                }
            }
            Ok(NetCost {
                item,
                count,
                components,
            })
        }
        let n = r.count_of::<NetOffer>(r.remaining())?;
        let mut out = Vec::with_capacity(r.initial_capacity(n));
        for _ in 0..n {
            let cost_a = cost(r)?;
            let result = Slot::read(r)?.ok_or_else(|| Error::new("empty merchant result"))?;
            let cost_b = if r.bool()? { Some(cost(r)?) } else { None };
            Reader::grow_charged(&mut out, n);
            out.push(NetOffer {
                cost_a,
                result,
                cost_b,
                out_of_stock: r.bool()?,
                uses: r.i32()?,
                max_uses: r.i32()?,
                xp: r.i32()?,
                special_price: r.i32()?,
                price_multiplier: r.f32()?,
                demand: r.i32()?,
            });
        }
        Ok(out)
    }
    fn write(v: &Vec<NetOffer>, w: &mut Writer) {
        fn cost(c: &NetCost, w: &mut Writer) {
            // Written for an older client, the item and the component types are its own ids, as a slot's are;
            // a component type it lacks is left out, as a stack's patch leaves it out.
            let older = matches!(ids::active(), Some((_, ids::Way::Down)));
            let components: Vec<_> = c
                .components
                .iter()
                .filter(|(kind, value)| !older || crate::item::sendable_added(*kind, value))
                .collect();
            w.varint(if older { older_item(c.item) } else { c.item });
            w.varint(c.count);
            w.varint(components.len() as i32);
            for (kind, value) in components {
                w.varint(if older { ids::component(*kind) } else { *kind });
                crate::item::write_value(*kind, value, w);
                if crate::item::has_tooltip_flag(*kind) {
                    w.bool(true);
                }
            }
        }
        w.varint(v.len() as i32);
        for o in v {
            cost(&o.cost_a, w);
            Slot::write(&Some(older_result(&o.result)), w);
            w.bool(o.cost_b.is_some());
            if let Some(b) = &o.cost_b {
                cost(b, w);
            }
            w.bool(o.out_of_stock);
            w.i32(o.uses);
            w.i32(o.max_uses);
            w.i32(o.xp);
            w.i32(o.special_price);
            w.f32(o.price_multiplier);
            w.i32(o.demand);
        }
    }
}
/// The item id of a trade's cost as an older client reads it: its own id, or the barrier's when it has none.
/// The server makes the trade itself, so the stand-in only shows; the id -1 is no item for the client.
fn older_item(item: i32) -> i32 {
    match ids::item(item) {
        id if id >= 0 => id,
        _ => ids::item(BARRIER),
    }
}
/// A trade's result as an older client is sent it: the stack, or a barrier of the same count when that client
/// has no id for the item. An empty result is refused ("Empty ItemStack not allowed"), see [`older_item`].
fn older_result(result: &Stack) -> Stack {
    let lacks = matches!(ids::active(), Some((_, ids::Way::Down))) && ids::item(result.item) < 0;
    if lacks {
        Stack::new(BARRIER, result.count)
    } else {
        result.clone()
    }
}
packet!(
    /// ClientboundMerchantOffersPacket.
    MerchantOffers {
        container: i32 => VarInt,
        offers: Vec<NetOffer> => Offers,
        level: i32 => VarInt,
        xp: i32 => VarInt,
        show_progress: bool => Bool,
        can_restock: bool => Bool,
    }
);

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for NetCost {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            components,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(components))
    }
}
impl crate::retained::OwnedHeap for NetOffer {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            cost_a,
            result,
            cost_b,
            out_of_stock,
            uses,
            max_uses,
            xp,
            special_price,
            price_multiplier,
            demand,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cost_a))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(result))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cost_b))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(out_of_stock))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(uses))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max_uses))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(xp))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(special_price))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(
                price_multiplier,
            ))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(demand))
    }
}
impl crate::retained::OwnedHeap for Offers {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{ServerVersion, ids::Way};

    /// A 1.21.11 server's emerald is item 899 there and 1036 in the pinned version (whose 899 is the
    /// spruce pressure plate): a trade's costs are renumbered on read, as stack items are.
    #[test]
    fn an_older_servers_trade_costs_are_renumbered() {
        let offers = vec![NetOffer {
            cost_a: NetCost {
                item: 899,
                count: 1,
                components: Vec::new(),
            },
            result: Stack::new(899, 1),
            cost_b: Some(NetCost {
                item: 899,
                count: 2,
                components: Vec::new(),
            }),
            out_of_stock: false,
            uses: 0,
            max_uses: 12,
            xp: 1,
            special_price: 0,
            price_multiplier: 0.05,
            demand: 0,
        }];
        let mut w = Writer::new();
        Offers::write(&offers, &mut w);
        let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
        let read = Offers::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(read[0].cost_a.item, 1036);
        assert_eq!(read[0].cost_b.as_ref().unwrap().item, 1036);
        assert_eq!(read[0].result.item, 1036);
    }

    /// The inverse of `an_older_servers_trade_costs_are_renumbered`: a pinned trade written for a
    /// 1.21.11 client renumbers down (emerald 1036 there is 899 in 1.21.11), and a pinned item with
    /// no 1.21.11 counterpart falls back to barrier (502 there).
    #[test]
    fn trade_costs_and_results_are_renumbered_for_an_older_client() {
        let pinned_without_1_21_11_id = 12;
        let offers = vec![
            NetOffer {
                cost_a: NetCost {
                    item: 1036,
                    count: 1,
                    components: Vec::new(),
                },
                result: Stack::new(1036, 1),
                cost_b: Some(NetCost {
                    item: 1036,
                    count: 2,
                    components: Vec::new(),
                }),
                out_of_stock: false,
                uses: 0,
                max_uses: 12,
                xp: 1,
                special_price: 0,
                price_multiplier: 0.05,
                demand: 0,
            },
            NetOffer {
                cost_a: NetCost {
                    item: pinned_without_1_21_11_id,
                    count: 1,
                    components: Vec::new(),
                },
                result: Stack::new(pinned_without_1_21_11_id, 3),
                cost_b: None,
                out_of_stock: false,
                uses: 0,
                max_uses: 1,
                xp: 0,
                special_price: 0,
                price_multiplier: 0.0,
                demand: 0,
            },
        ];
        let mut w = Writer::new();
        let older_barrier = {
            let _down = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Down);
            assert!(ids::item(pinned_without_1_21_11_id) < 0);
            Offers::write(&offers, &mut w);
            ids::item(BARRIER)
        };
        // Pinned barrier 594 renumbers down to 502 in 1.21.11.
        assert_eq!(older_barrier, 502);
        let read = Offers::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(read[0].cost_a.item, 899);
        assert_eq!(read[0].cost_b.as_ref().unwrap().item, 899);
        assert_eq!(read[0].result.item, 899);
        assert_eq!(read[1].cost_a.item, 502);
        assert_eq!(read[1].result.item, 502);
        assert_eq!(read[1].result.count, 3);
    }
}
