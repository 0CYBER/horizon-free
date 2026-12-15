//! Placement and support rules for paintings, independent of the loaded world.
use horizon_client::{entities::Painting, random_source};
use horizon_core::random::RandomSource;
use std::sync::Arc;

/// The same initial entity for client placement prediction and server creation.
pub fn candidate(id: u32, pos: [i32; 3], facing: u8) -> Painting {
    Painting {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        pos,
        facing,
        variant: Arc::from(""),
        width: 1,
        height: 1,
        check_interval: 0,
        size_answer: None,
    }
}

/// `Painting.create`: test the placeable variants in tag order and select
/// uniformly from the largest survivors. Leave the entity RNG untouched when
/// there is no candidate. Only the chosen id needs an owned reference.
pub fn select_variant<'a>(
    candidate: &mut Painting,
    variants: impl Iterator<Item = (&'a Arc<str>, i32, i32)>,
    mut survives: impl FnMut(&Painting) -> bool,
) -> bool {
    let mut fitting = Vec::new();
    for (id, width, height) in variants {
        (candidate.width, candidate.height) = (width, height);
        if survives(candidate) {
            fitting.push((id, width, height));
        }
    }
    let Some(largest) = fitting.iter().map(|&(_, w, h)| w * h).max() else {
        return false;
    };
    fitting.retain(|&(_, w, h)| w * h >= largest);
    let pick = random_source::entity()
        .next_int_bound(fitting.len() as i32)
        .unwrap_or(0) as usize;
    let (id, width, height) = fitting[pick];
    (candidate.variant, candidate.width, candidate.height) = (id.clone(), width, height);
    true
}

/// `HangingEntity.survives`: every cell directly behind the painting has to
/// support it. The caller supplies the loaded block facts for each position.
pub fn wall_support(
    (lo, hi): ([f64; 3], [f64; 3]),
    step: [i32; 3],
    mut supports: impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    // calculateSupportBox: moved half a block into the wall, deflated.
    let s = step.map(f64::from);
    let (slo, shi) = (
        std::array::from_fn::<f64, 3, _>(|i| lo[i] - s[i] * 0.5 + 1.0e-7),
        std::array::from_fn::<f64, 3, _>(|i| hi[i] - s[i] * 0.5 - 1.0e-7),
    );
    for x in slo[0].floor() as i32..=shi[0].floor() as i32 {
        for y in slo[1].floor() as i32..=shi[1].floor() as i32 {
            for z in slo[2].floor() as i32..=shi[2].floor() as i32 {
                if !supports(x, y, z) {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_includes_each_backing_cell_but_not_the_outer_edge() {
        let bounds = ([0.0, 63.0, 10.0], [2.0, 65.0, 10.0625]);
        let step = [0, 0, 1];
        assert!(wall_support(bounds, step, |x, y, z| {
            (0..2).contains(&x) && (63..65).contains(&y) && z == 9
        }));
        for missing in [(0, 63), (0, 64), (1, 63), (1, 64)] {
            assert!(!wall_support(bounds, step, |x, y, _| (x, y) != missing));
        }
    }

    #[test]
    fn the_largest_surviving_variant_wins_even_if_a_larger_one_is_registered() {
        let mut painting = candidate(3, [0, 64, 0], 0);
        let variants = [
            (Arc::from("small"), 1, 1),
            (Arc::from("blocked"), 4, 4),
            (Arc::from("wide"), 3, 1),
        ];
        assert!(select_variant(
            &mut painting,
            variants.iter().map(|(id, w, h)| (id, *w, *h)),
            |p| p.height <= 2,
        ));
        assert_eq!(&*painting.variant, "wide");
        assert_eq!((painting.width, painting.height), (3, 1));
    }
}
