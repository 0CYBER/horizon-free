//! The per-state block facts, one record per distinct set of facts.
//!
//! A registry of a modded pack holds about a million block states, and most
//! states of one block carry the very same facts (a stair's 40 states differ in
//! their outline, not in their name, item, sounds, hardness or class chain). A
//! `Vec<StateFacts>` held a ~250-byte record for each of them; the table keeps
//! each distinct record once and a `u32` per state that names it.
use super::{Sounds, StateFacts};
use horizon_core::interned_table::{Interned, InternedBuilder, InternedTable};

/// The facts of every registry state, in registry order.
pub type StateTable = InternedTable<StateFacts>;
/// Builds a [`StateTable`], one state at a time.
pub type StateTableBuilder = InternedBuilder<StateFacts>;
use std::sync::Arc;

/// What makes two records equal: every scalar, and the identity of every
/// shared string or list (equal text behind two pointers only makes two
/// records, never a wrong one).
#[derive(PartialEq, Eq, Hash)]
pub struct Key {
    shared: [usize; 11],
    floats: [u32; 5],
    bits: [u64; 2],
}

fn thin<T: ?Sized>(shared: &Arc<T>) -> usize {
    Arc::as_ptr(shared) as *const () as usize
}

impl Interned for StateFacts {
    type Key = Key;
    fn key(&self) -> Key {
        let state = self;
        // Every field is named, so a field added to the record is a compile
        // error here until it is part of the key.
        let StateFacts {
            name,
            emission,
            dynamic_light,
            dampening,
            skylight_down,
            shape_occlusion,
            can_occlude,
            solid_render,
            hardness,
            requires_tool,
            replaceable,
            random_ticks,
            block_entity,
            render_shape,
            destroy_overlay,
            full_collision,
            friction,
            explosion_resistance,
            item,
            pick_item,
            sounds,
            fluid,
            fluid_level,
            fluid_falling,
            waterlogged,
            random_offset,
            outline_offset,
            legacy_solid,
            sturdy_full,
            classes,
            outline,
            outline_edges,
            map_color,
            spawn_terrain_particles,
        } = state;
        let Sounds {
            volume,
            pitch,
            break_sound,
            step,
            place,
            hit,
            fall,
        } = sounds;
        let flags = [
            *dynamic_light,
            *skylight_down,
            *shape_occlusion,
            *can_occlude,
            *solid_render,
            *requires_tool,
            *replaceable,
            *random_ticks,
            *block_entity,
            *destroy_overlay,
            *full_collision,
            *fluid_falling,
            *waterlogged,
            *random_offset,
            *outline_offset,
            *legacy_solid,
            *spawn_terrain_particles,
        ]
        .iter()
        .enumerate()
        .fold(0u64, |bits, (i, &on)| bits | (u64::from(on) << i));
        let small = u64::from(*emission)
            | u64::from(*dampening) << 8
            | u64::from(*fluid_level) << 16
            | u64::from(*sturdy_full) << 24
            | u64::from(*map_color) << 32
            | (*render_shape as u64) << 40
            | (*fluid as u64) << 48;
        Key {
            shared: [
                thin(name),
                thin(item),
                thin(pick_item),
                thin(break_sound),
                thin(step),
                thin(place),
                thin(hit),
                thin(fall),
                thin(classes),
                thin(outline),
                thin(outline_edges),
            ],
            floats: [
                hardness.to_bits(),
                friction.to_bits(),
                explosion_resistance.to_bits(),
                volume.to_bits(),
                pitch.to_bits(),
            ],
            bits: [flags, small],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{Fluid, RenderShape};

    fn record(name: &Arc<str>, hardness: f32) -> StateFacts {
        let empty: Arc<str> = Arc::from("");
        StateFacts {
            name: name.clone(),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: false,
            shape_occlusion: false,
            can_occlude: false,
            solid_render: false,
            hardness,
            requires_tool: false,
            replaceable: false,
            random_ticks: false,
            block_entity: false,
            render_shape: RenderShape::Model,
            destroy_overlay: true,
            full_collision: false,
            friction: 0.6,
            explosion_resistance: 1.0,
            item: empty.clone(),
            pick_item: empty.clone(),
            sounds: Sounds {
                volume: 1.0,
                pitch: 1.0,
                break_sound: empty.clone(),
                step: empty.clone(),
                place: empty.clone(),
                hit: empty.clone(),
                fall: empty,
            },
            fluid: Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            outline_offset: false,
            legacy_solid: false,
            sturdy_full: 0,
            classes: Arc::from(Vec::new()),
            outline: Arc::from(Vec::new()),
            outline_edges: Arc::from(Vec::new()),
            map_color: 0,
            spawn_terrain_particles: true,
        }
    }

    #[test]
    fn equal_records_are_kept_once_and_read_back_per_state() {
        let name: Arc<str> = Arc::from("test:block");
        let mut a = record(&name, 1.0);
        a.classes = Arc::from(Vec::new());
        let b = {
            let mut b = record(&name, 1.0);
            b.classes = a.classes.clone();
            b.outline = a.outline.clone();
            b.outline_edges = a.outline_edges.clone();
            b.item = a.item.clone();
            b.pick_item = a.pick_item.clone();
            b.sounds = a.sounds.clone();
            b
        };
        let mut c = b.clone();
        c.hardness = 2.0;
        let mut d = b.clone();
        d.fluid_level = 3;
        let table: StateTable = vec![a.clone(), b.clone(), c.clone(), b.clone(), d.clone()].into();
        assert_eq!(table.len(), 5);
        assert_eq!(table.distinct(), 3);
        let wanted = [&a, &b, &c, &b, &d];
        for (i, want) in wanted.iter().enumerate() {
            assert_eq!(format!("{:?}", table[i]), format!("{want:?}"));
            assert_eq!(format!("{:?}", table.get(i).unwrap()), format!("{want:?}"));
        }
        assert!(table.get(5).is_none());
        assert_eq!(table.iter().count(), 5);
        assert_eq!((&table).into_iter().count(), 5);
    }

    #[test]
    fn changing_one_state_leaves_the_states_that_shared_its_record() {
        let name: Arc<str> = Arc::from("test:block");
        let a = record(&name, 1.0);
        let mut table: StateTable = vec![a.clone(), a.clone(), a].into();
        assert_eq!(table.distinct(), 1);
        table.make_mut(1).random_ticks = true;
        assert!(!table[0].random_ticks);
        assert!(table[1].random_ticks);
        assert!(!table[2].random_ticks);
    }
}
