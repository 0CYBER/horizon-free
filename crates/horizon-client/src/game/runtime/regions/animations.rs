//! Block entity animations travelling with a region's chunks.
//!
//! A split, its installation in a worker and its return must agree on the maps.
//! The client gateway map stays with the level. A recycled worker clears that
//! map too, while keeping its random streams and renderer caches.

use super::{Lending, array_chunk, fx_split};
use horizon_client::block_entity_anim::BlockEntityAnims;
use std::mem::take;

macro_rules! region_maps {
    ($($map:ident),+ $(,)?) => {
        pub(super) fn split(
            level: &mut BlockEntityAnims,
            regions: &Lending<'_>,
        ) -> impl FnMut(usize) -> BlockEntityAnims + use<> {
            $(let mut $map = fx_split(&mut level.$map, regions, array_chunk);)+
            move |region| BlockEntityAnims {
                $($map: take(&mut $map[region]),)+
                ..Default::default()
            }
        }

        pub(super) fn install(worker: &mut BlockEntityAnims, part: &mut BlockEntityAnims) {
            $(worker.$map = take(&mut part.$map);)+
        }

        pub(super) fn absorb(level: &mut BlockEntityAnims, worker: &mut BlockEntityAnims) {
            $(level.$map.extend(worker.$map.drain());)+
        }

        pub(super) fn clear_spare(worker: &mut BlockEntityAnims) {
            $(worker.$map.clear();)+
            worker.gateways.clear();
        }
    };
}

region_maps!(
    chests,
    books,
    shulkers,
    bells,
    conduits,
    skulls,
    pots,
    gateway_servers,
    conduit_servers,
);
