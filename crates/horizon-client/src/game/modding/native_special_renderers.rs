//! Special item models drawn by mods' renderers on the client:
//! `native_register_special_model_renderer` (NeoForge's `RegisterSpecialModelRendererEvent`) is
//! asked once at start, before resources load, and its types are what a `minecraft:special` model
//! may name besides vanilla's, or in place of one; a model resolves its type to the renderer's
//! slot when it decodes. When an item of such a model is resolved for drawing, on the main thread,
//! the type's renderer answers the resource models to draw (`ItemEnv::special_model_parts`),
//! checked here, then prepared by the item renderer, which bakes them once. The prepared answer
//! is kept by the stack for each model node for as long as that stack is drawn unchanged, so it
//! is asked once across frames, every display context draws the same answer, and a draw looks
//! nothing up by name.
use super::native_entity_renderers::Resolved;
use horizon_assets::{
    item_model::{
        DisplayContext, PreparedParts, SpecialModelSlot, SpecialPart, SpecialPartKind, StackView,
    },
    math::Mat4,
};
use horizon_client::fast_hash::{FxHashMap, FxHasher};
use horizon_core::nbt::Tag;
use mod_api::{
    ClientHost, ItemDisplayContext, MAX_SPECIAL_MODEL_PARTS, SpecialModelContext, SpecialModelPart,
    SpecialModelRenderer, SpecialPartContent,
};
use serde_json::Value;
use std::{
    hash::{Hash, Hasher},
    sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, atomic::Ordering},
};

/// The registrations, by slot ([`SpecialModelSlot`]): each type and its renderer, kept once at
/// start.
static REGISTERED: OnceLock<
    Vec<(
        String,
        SpecialModelContext,
        Resolved<dyn SpecialModelRenderer>,
    )>,
> = OnceLock::new();

/// The prepared answers of the stacks drawn since the last frame began.
static ANSWERS: LazyLock<Mutex<Answers>> = LazyLock::new(Mutex::default);

fn answers() -> MutexGuard<'static, Answers> {
    ANSWERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps the mods' registrations in slot order, once per process (false when they already were).
#[allow(dead_code)]
pub(super) fn register(renderers: Vec<(String, Arc<dyn SpecialModelRenderer>)>) -> bool {
    register_with_context(
        renderers
            .into_iter()
            .map(|(kind, renderer)| (kind, SpecialModelContext::STACK, renderer))
            .collect(),
    )
}

/// Keeps the mods' registrations and caching contexts in slot order, once per process.
pub(super) fn register_with_context(
    renderers: Vec<(String, SpecialModelContext, Arc<dyn SpecialModelRenderer>)>,
) -> bool {
    REGISTERED
        .set(
            renderers
                .into_iter()
                .map(|(kind, context, renderer)| (kind, context, Resolved::new(renderer)))
                .collect(),
        )
        .is_ok()
}

/// On every resource reload: the renderers that failed are asked again, and no answer is kept
/// (the model nodes and baked models they belonged to are gone).
pub(in crate::game) fn reload() {
    for (_, _, resolved) in REGISTERED.get().into_iter().flatten() {
        resolved.failed.store(false, Ordering::Relaxed);
    }
    let mut answers = answers();
    answers.kept.clear();
    answers.refused.clear();
}

/// Once per frame of the view `view` (its game's address), before it is drawn: the answers of
/// stacks no view's last frame drew are dropped, so what is kept is bounded by what is on screen.
/// Splitscreen's views draw one after another, each keeping what it drew.
pub(in crate::game) fn begin_frame(view: usize) {
    answers().begin_frame(view);
}

/// What the renderer of `slot` draws for `stack` in the model node of `config`: the kept answer
/// when this node drew an equal stack last frame or this one, else the renderer's, checked,
/// prepared by `prepare` and kept. `None` when no mod registered it, when it failed since
/// resources last loaded, or when it fails now.
pub(in crate::game) fn parts(
    host: &dyn ClientHost,
    slot: SpecialModelSlot,
    config: &Arc<Tag>,
    stack: &StackView,
    prepare: impl FnOnce(&[SpecialPart]) -> PreparedParts,
) -> Option<PreparedParts> {
    let (kind, context, resolved) = REGISTERED.get()?.get(slot.0 as usize)?;
    parts_with(
        kind, *context, resolved, &ANSWERS, host, config, stack, prepare,
    )
}

fn parts_with(
    kind: &str,
    context: SpecialModelContext,
    resolved: &Resolved<dyn SpecialModelRenderer>,
    store: &Mutex<Answers>,
    host: &dyn ClientHost,
    config: &Arc<Tag>,
    stack: &StackView,
    prepare: impl FnOnce(&[SpecialPart]) -> PreparedParts,
) -> Option<PreparedParts> {
    if resolved.failed.load(Ordering::Relaxed) {
        return None;
    }
    let cache_across_frames = context == SpecialModelContext::STACK;
    answer(
        store,
        Arc::as_ptr(config) as usize,
        stack,
        cache_across_frames,
        || {
            // A stack the API can't take is refused alone: the renderer isn't at fault.
            use super::api_values::TryIntoApi;
            let api_stack = stack
                .try_into_api()
                .map_err(|e| warn_unreadable_once(kind, &stack.item, || format!("{e:?}")))
                .ok()?;
            let parts = guarded(kind, &stack.item, resolved, || {
                resolved.inner.extract(host, &api_stack, config)
            })?;
            Some(prepare(&parts))
        },
    )
}

/// Says once per type and item that a stack of the item couldn't be given to the type's
/// renderer, so it draws the missing model.
fn warn_unreadable_once(kind: &str, item: &str, error: impl FnOnce() -> String) {
    static SEEN: Mutex<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>> =
        Mutex::new(std::collections::BTreeMap::new());
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if seen.get(kind).is_some_and(|items| items.contains(item)) {
        return;
    }
    seen.entry(kind.to_owned())
        .or_default()
        .insert(item.to_owned());
    drop(seen);
    let error = error();
    log::warn!(
        "Horizon: a stack of {item} can't be read for the special model renderer of {kind} ({error}); it draws the missing model"
    );
}

/// The answer for `stack` in the model node `node`: the one kept in `answers` for an equal stack,
/// else what `ask` answers, kept. The lock isn't held while `ask` runs the mod's renderer.
fn answer(
    answers: &Mutex<Answers>,
    node: usize,
    stack: &StackView,
    cache_across_frames: bool,
    ask: impl FnOnce() -> Option<PreparedParts>,
) -> Option<PreparedParts> {
    let lock = || answers.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (node, stack_hash(stack));
    if let Some(kept) = lock().drawn(key, stack, cache_across_frames) {
        return Some(kept);
    }
    if lock()
        .refused
        .get(&key)
        .is_some_and(|stacks| stacks.contains(stack))
    {
        return None;
    }
    let Some(prepared) = ask() else {
        lock().refused.entry(key).or_default().push(stack.clone());
        return None;
    };
    lock().keep(key, stack, prepared.clone());
    Some(prepared)
}

/// The prepared answers kept, by model node (its `config`'s address, stable until resources
/// reload) and the stack's [`stack_hash`].
#[derive(Default)]
struct Answers {
    /// Counts the frames begun, by any view.
    frame: u64,
    /// Each view's last two frames: when its previous one began and its current one.
    views: FxHashMap<usize, [u64; 2]>,
    kept: FxHashMap<(usize, u64), Vec<Kept>>,
    refused: FxHashMap<(usize, u64), Vec<StackView>>,
}
/// A view no frame of which began for this many frames (of all views) is gone.
const VIEW_GONE_AFTER: u64 = 256;
struct Kept {
    stack: StackView,
    prepared: PreparedParts,
    /// The frame (of any view) that last drew it.
    drawn: u64,
}
impl Answers {
    /// The answer kept for a stack equal to `stack`, now drawn in this frame.
    /// When `cache_across_frames` is false (`SpecialModelContext::FRAME`), only an answer
    /// already extracted in this same frame is reused.
    fn drawn(
        &mut self,
        key: (usize, u64),
        stack: &StackView,
        cache_across_frames: bool,
    ) -> Option<PreparedParts> {
        let frame = self.frame;
        let kept = self
            .kept
            .get_mut(&key)?
            .iter_mut()
            .find(|k| k.stack == *stack)?;
        if !cache_across_frames && kept.drawn != frame {
            return None;
        }
        kept.drawn = frame;
        Some(kept.prepared.clone())
    }
    fn keep(&mut self, key: (usize, u64), stack: &StackView, prepared: PreparedParts) {
        let entries = self.kept.entry(key).or_default();
        if let Some(existing) = entries.iter_mut().find(|k| k.stack == *stack) {
            existing.prepared = prepared;
            existing.drawn = self.frame;
        } else {
            entries.push(Kept {
                stack: stack.clone(),
                prepared,
                drawn: self.frame,
            });
        }
    }
    /// Starts the next frame of `view`, keeping only the answers drawn since the oldest of the
    /// views' previous frames began: what some view's last frame may have drawn.
    fn begin_frame(&mut self, view: usize) {
        self.refused.clear();
        self.frame += 1;
        let frame = self.frame;
        // A view's first frame keeps what was drawn before it began, as if its own.
        let starts = self.views.entry(view).or_insert([frame - 1; 2]);
        *starts = [starts[1], frame];
        self.views
            .retain(|_, [_, current]| frame - *current < VIEW_GONE_AFTER);
        let since = self.views.values().map(|[previous, _]| *previous).min();
        let since = since.unwrap_or(frame);
        self.kept.retain(|_, kept| {
            kept.retain(|k| k.drawn >= since);
            !kept.is_empty()
        });
    }
}

/// A hash of `stack` that equal stacks share, read in place.
fn stack_hash(stack: &StackView) -> u64 {
    let mut h = FxHasher::default();
    stack.item.hash(&mut h);
    stack.count.hash(&mut h);
    stack.bundle_selected.hash(&mut h);
    for (component, value) in &stack.patch {
        component.hash(&mut h);
        match value {
            Some(value) => value_hash(value).hash(&mut h),
            None => h.write_u8(0xFF),
        }
    }
    h.finish()
}
/// A hash of `value` that equal values share; an object's keys in any order.
fn value_hash(value: &Value) -> u64 {
    let mut h = FxHasher::default();
    std::mem::discriminant(value).hash(&mut h);
    match value {
        Value::Null => h.write_u8(0),
        Value::Bool(b) => b.hash(&mut h),
        Value::Number(n) => n.as_f64().map(f64::to_bits).hash(&mut h),
        Value::String(s) => s.hash(&mut h),
        Value::Array(items) => {
            for item in items {
                value_hash(item).hash(&mut h);
            }
        }
        Value::Object(fields) => fields
            .iter()
            .fold(0u64, |sum, (key, value)| {
                let mut field = FxHasher::default();
                key.hash(&mut field);
                value_hash(value).hash(&mut field);
                sum.wrapping_add(field.finish())
            })
            .hash(&mut h),
    }
    h.finish()
}

#[derive(Debug)]
enum PartError {
    Renderer(String),
    Unreadable(String),
}

/// Refuse unreadable stack data for this item only. Renderer errors last until reload.
fn guarded(
    kind: &str,
    item: &str,
    resolved: &Resolved<dyn SpecialModelRenderer>,
    extract: impl FnOnce() -> Result<Vec<SpecialModelPart>, String>,
) -> Option<Vec<SpecialPart>> {
    if resolved.failed.load(Ordering::Relaxed) {
        return None;
    }
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(extract))
        .unwrap_or_else(|_| Err("it panicked".into()))
        .map_err(PartError::Renderer)
        .and_then(|parts| checked(&parts));
    match answer {
        Ok(parts) => Some(parts),
        Err(PartError::Unreadable(error)) => {
            warn_unreadable_once(kind, item, || error);
            None
        }
        Err(PartError::Renderer(error)) => {
            if !resolved.failed.swap(true, Ordering::Relaxed) {
                log::warn!(
                    "Horizon: the special model renderer of {kind} failed ({error}); its models draw the missing model until resources reload"
                );
            }
            None
        }
    }
}

/// `parts` as the resolver takes them, or why they are refused: more than
/// [`MAX_SPECIAL_MODEL_PARTS`], a transform/item_transform that isn't finite, or a nested stack
/// that can't be read. Nothing is kept of a refusal.
fn checked(parts: &[SpecialModelPart]) -> Result<Vec<SpecialPart>, PartError> {
    if parts.len() > MAX_SPECIAL_MODEL_PARTS {
        return Err(PartError::Renderer(format!(
            "{} parts, more than {MAX_SPECIAL_MODEL_PARTS}",
            parts.len()
        )));
    }
    let quads: usize = parts
        .iter()
        .flat_map(|part| &part.quads)
        .map(Vec::len)
        .sum();
    if quads > mod_api::MAX_SPECIAL_MODEL_QUADS {
        return Err(PartError::Renderer(format!(
            "{quads} quads, more than {}",
            mod_api::MAX_SPECIAL_MODEL_QUADS
        )));
    }
    parts
        .iter()
        .map(|part| {
            let label = match &part.content {
                _ if part.quads.is_some() => "quads",
                SpecialPartContent::Model(model) => model.as_str(),
                SpecialPartContent::Stack { .. } => "nested stack",
            };
            let [a, b, c, d, e, f, g, h, i, j, k, l] = part.transform;
            let pose =
                Mat4::from_row_major([a, b, c, d, e, f, g, h, i, j, k, l, 0.0, 0.0, 0.0, 1.0]);
            if !pose.is_finite() {
                return Err(PartError::Renderer(format!(
                    "{label}'s transform isn't finite"
                )));
            }
            let item_transform = match part.item_transform {
                Some(t) => {
                    let all_finite = t
                        .rotation
                        .into_iter()
                        .chain(t.translation)
                        .chain(t.scale)
                        .all(f32::is_finite);
                    if !all_finite {
                        return Err(PartError::Renderer(format!(
                            "{label}'s item transform isn't finite"
                        )));
                    }
                    Some(horizon_assets::model::ItemTransform {
                        rotation: t.rotation,
                        translation: t.translation,
                        scale: t.scale,
                    })
                }
                None => None,
            };
            let kind = match (&part.quads, &part.content) {
                (Some(quads), _) => SpecialPartKind::Quads(
                    quads
                        .iter()
                        .map(model_quad)
                        .collect::<Result<_, _>>()
                        .map_err(PartError::Renderer)?,
                ),
                (None, SpecialPartContent::Model(model)) => SpecialPartKind::Model(model.clone()),
                (None, SpecialPartContent::Stack { stack, display }) => {
                    let display = display_context(*display).map_err(PartError::Renderer)?;
                    let engine_stack = super::api_values::stack_value(stack)
                        .map_err(|e| PartError::Unreadable(format!("nested stack: {e:?}")))?;
                    if i32::try_from(engine_stack.count).is_err() {
                        return Err(PartError::Unreadable(format!(
                            "nested stack count {} exceeds i32::MAX",
                            engine_stack.count
                        )));
                    }
                    SpecialPartKind::Stack {
                        stack: horizon_client::item_render::stack_view(&engine_stack),
                        display,
                    }
                }
            };
            Ok(SpecialPart {
                kind,
                pose,
                tints: part.tints.iter().map(|&argb| argb as i32).collect(),
                item_transform,
            })
        })
        .collect()
}

/// A renderer's quad as a baked model's, shaded by the side it faces as an element's face is.
fn model_quad(quad: &mod_api::SpecialModelQuad) -> Result<horizon_assets::bake::ModelQuad, String> {
    let finite = quad.positions.iter().flatten().all(|v| v.is_finite())
        && quad.uv.iter().flatten().all(|v| v.is_finite());
    if !finite {
        return Err(format!("a quad of {} isn't finite", quad.sprite));
    }
    if quad.light_emission > 15 {
        return Err(format!(
            "a quad of {} has light {}",
            quad.sprite, quad.light_emission
        ));
    }
    // An index past any list of tints draws white, as no index does.
    let tint_index = quad
        .tint_index
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1);
    Ok(horizon_assets::bake::ModelQuad {
        positions: quad.positions,
        uv: quad.uv,
        facing: quad_facing(&quad.positions),
        cull: None,
        material: horizon_assets::model::Material {
            sprite: quad.sprite.clone(),
            force_translucent: quad.force_translucent,
        },
        tint_index,
        shade_direction_override: None,
        light_emission: quad.light_emission,
        light: [0; 2],
        color: None,
        ambient_occlusion: None,
        render_type: None,
        shade: true,
    })
}

/// The side a renderer's quad faces, by all four corners (its diagonals' cross product): three of
/// them in a line, or coordinates whose product is past an `f32`, still leave it a side. Up for a
/// quad with no area.
fn quad_facing(corners: &[[f32; 3]; 4]) -> horizon_assets::model::Direction {
    use horizon_assets::model::Direction;
    let across = |to: usize, from: usize| -> [f64; 3] {
        std::array::from_fn(|i| f64::from(corners[to][i]) - f64::from(corners[from][i]))
    };
    let (a, b) = (across(2, 0), across(3, 1));
    let normal = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let mut best = (0.0, Direction::Up);
    // The first of two equal sides wins, as in `horizon_assets::bake::facing`.
    for (direction, dot) in Direction::ALL.into_iter().zip([
        -normal[1], normal[1], -normal[2], normal[2], -normal[0], normal[0],
    ]) {
        if dot > best.0 {
            best = (dot, direction);
        }
    }
    best.1
}

fn display_context(display: ItemDisplayContext) -> Result<DisplayContext, String> {
    Ok(match display {
        ItemDisplayContext::None => DisplayContext::None,
        ItemDisplayContext::ThirdPersonLeftHand => DisplayContext::ThirdPersonLeftHand,
        ItemDisplayContext::ThirdPersonRightHand => DisplayContext::ThirdPersonRightHand,
        ItemDisplayContext::FirstPersonLeftHand => DisplayContext::FirstPersonLeftHand,
        ItemDisplayContext::FirstPersonRightHand => DisplayContext::FirstPersonRightHand,
        ItemDisplayContext::Head => DisplayContext::Head,
        ItemDisplayContext::Gui => DisplayContext::Gui,
        ItemDisplayContext::Ground => DisplayContext::Ground,
        ItemDisplayContext::Fixed => DisplayContext::Fixed,
        ItemDisplayContext::OnShelf => DisplayContext::OnShelf,
        _ => return Err("nested stack display context isn't supported".into()),
    })
}

#[cfg(test)]
#[path = "native_special_renderers/frame_tests.rs"]
pub(in crate::game) mod frame_tests;

#[cfg(test)]
mod tests {
    use super::*;

    struct Unused;
    impl SpecialModelRenderer for Unused {
        fn extract(
            &self,
            _: &dyn ClientHost,
            _: &mod_api::ItemStack,
            _: &Tag,
        ) -> Result<Vec<SpecialModelPart>, String> {
            unreachable!("the tests answer through `guarded`'s closure")
        }
    }

    fn renderer() -> Resolved<dyn SpecialModelRenderer> {
        Resolved::new(Arc::new(Unused))
    }

    /// A renderer's quads reach the resolver with the side they face; one that isn't finite, or
    /// too many of them, refuses the answer.
    #[test]
    fn quads_reach_the_resolver_checked() {
        let mut quad = mod_api::SpecialModelQuad::new(
            [
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
            ],
            [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            "t:block/a",
        );
        quad.tint_index = Some(1);
        quad.light_emission = 15;
        quad.force_translucent = true;
        let answer = |quads: Vec<mod_api::SpecialModelQuad>| {
            guarded("t:quads", "t:quads", &renderer(), || {
                Ok(vec![SpecialModelPart::from_quads(quads)])
            })
        };
        let parts = answer(vec![quad.clone()]).unwrap();
        let SpecialPartKind::Quads(quads) = &parts[0].kind else {
            panic!("{:?}", parts[0].kind);
        };
        assert_eq!(quads[0].facing, horizon_assets::model::Direction::Up);
        assert_eq!(quads[0].material.sprite, "t:block/a");
        assert_eq!((quads[0].positions, quads[0].uv), (quad.positions, quad.uv));
        assert_eq!((quads[0].tint_index, quads[0].light_emission), (1, 15));
        assert!(quads[0].material.force_translucent);

        let mut broken = quad.clone();
        broken.positions[2][1] = f32::NAN;
        assert!(answer(vec![broken]).is_none());
        let mut broken = quad.clone();
        broken.light_emission = 16;
        assert!(answer(vec![broken]).is_none());
        let mut broken = quad.clone();
        broken.tint_index = Some(u32::MAX);
        let parts = answer(vec![broken]).unwrap();
        let SpecialPartKind::Quads(quads) = &parts[0].kind else {
            panic!("{:?}", parts[0].kind);
        };
        assert_eq!(quads[0].tint_index, -1, "past every tint: white");
        assert!(answer(vec![quad.clone(); mod_api::MAX_SPECIAL_MODEL_QUADS]).is_some());
        assert!(answer(vec![quad; mod_api::MAX_SPECIAL_MODEL_QUADS + 1]).is_none());
    }

    /// A quad with three corners in a line, or very large, is shaded by the side it faces.
    #[test]
    fn a_quad_faces_by_all_its_corners() {
        use horizon_assets::model::Direction;
        let east = [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 2.0, 0.0], [0.0, 2.0, 1.0]];
        assert_eq!(quad_facing(&east), Direction::East);
        let [a, b, c, d] = east;
        assert_eq!(quad_facing(&[d, c, b, a]), Direction::West);
        let large = f32::MAX;
        let south = [
            [-large, large, 0.0],
            [-large, -large, 0.0],
            [large, -large, 0.0],
            [large, large, 0.0],
        ];
        assert_eq!(quad_facing(&south), Direction::South);
        assert_eq!(quad_facing(&[[1.0; 3]; 4]), Direction::Up, "no area");
    }

    /// A renderer's parts reach the resolver posed by their row-major transform and tinted.
    #[test]
    fn parts_reach_the_resolver_posed_and_tinted() {
        let parts = guarded("t:pan", "t:pan", &renderer(), || {
            Ok(vec![
                SpecialModelPart::new("t:item/a")
                    .translated([1.0, 2.0, 3.0])
                    .with_tints(vec![0xFF11_2233]),
            ])
        })
        .unwrap();
        assert_eq!(parts[0].kind, SpecialPartKind::Model("t:item/a".into()));
        assert_eq!(parts[0].pose.0, Mat4::translation([1.0, 2.0, 3.0]).0);
        assert_eq!(parts[0].tints, [0xFF11_2233_u32 as i32]);
    }

    #[test]
    fn stack_parts_convert_to_engine_stack_views() {
        crate::game::api_values::prepare_stack_boundary_tests();
        let key = mod_api::__private::item_key("minecraft:stick").unwrap();
        let api_stack = mod_api::ItemStack::new(key, 3).unwrap();
        let parts = checked(&[
            SpecialModelPart::stack(api_stack, ItemDisplayContext::Fixed)
                .translated([0.5, 0.25, 0.5]),
        ])
        .unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(
            parts[0].kind,
            SpecialPartKind::Stack {
                stack: StackView::new("minecraft:stick", 3),
                display: DisplayContext::Fixed,
            }
        );
        assert_eq!(parts[0].pose.0, Mat4::translation([0.5, 0.25, 0.5]).0);
    }

    #[test]
    fn unreadable_nested_stack_does_not_disable_the_renderer() {
        crate::game::api_values::prepare_stack_boundary_tests();
        let key = mod_api::__private::item_key("minecraft:stick").unwrap();
        let mut stack = mod_api::ItemStack::of(key);
        let invalid = Tag::compound([(
            "on_consume_effects",
            Tag::List(vec![Tag::compound([
                ("type", Tag::String("example:charge".into())),
                ("amount", Tag::End),
            ])]),
        )]);
        stack
            .set_components([("minecraft:consumable".into(), invalid)].into())
            .unwrap();
        let resolved = renderer();
        let failed = guarded("t:pan", "t:bad", &resolved, || {
            Ok(vec![SpecialModelPart::stack(
                stack,
                ItemDisplayContext::Gui,
            )])
        });
        assert_eq!(failed, None);
        let huge_count = mod_api::ItemStack::new(key, i32::MAX as u32 + 1).unwrap();
        let failed_count = guarded("t:pan", "t:huge_count", &resolved, || {
            Ok(vec![SpecialModelPart::stack(
                huge_count,
                ItemDisplayContext::Gui,
            )])
        });
        assert_eq!(failed_count, None);
        assert_eq!(
            guarded("t:pan", "t:good", &resolved, || Ok(Vec::new())),
            Some(Vec::new())
        );
    }

    #[test]
    fn unreadable_answers_are_retained_only_for_the_frame() {
        let answers = Mutex::<Answers>::default();
        let stack = StackView::new("t:pan", 1);
        let asked = std::cell::Cell::new(0);
        let draw = || {
            answer(&answers, 1, &stack, true, || {
                asked.set(asked.get() + 1);
                None
            })
        };
        assert!(draw().is_none());
        assert!(draw().is_none());
        assert_eq!(asked.get(), 1);
        answers.lock().unwrap().begin_frame(1);
        assert!(draw().is_none());
        assert_eq!(asked.get(), 2);
    }

    /// An unchanged stack is asked once for as long as every frame draws it, however many stacks
    /// a model node draws; another stack, or the same stack in another node, is asked anew. A
    /// stack a frame didn't draw, or any after a reload, is asked again.
    #[test]
    fn an_unchanged_stack_is_extracted_once_across_frames() {
        const VIEW: usize = 1;
        let answers = Mutex::<Answers>::default();
        let asked = std::cell::Cell::new(0);
        let draw = |node: usize, stack: &StackView| {
            answer(&answers, node, stack, true, || {
                asked.set(asked.get() + 1);
                Some(PreparedParts(Arc::new(stack.count)))
            })
            .unwrap()
        };
        let count = |prepared: PreparedParts| *prepared.0.downcast_ref::<i32>().unwrap();
        // Nodes far from any real `config` address; 100 stacks of the pan in a stable order,
        // more than any fixed count would keep.
        let (pan, pot) = (1, 2);
        let stacks: Vec<StackView> = (1..=100).map(|n| StackView::new("t:pan", n)).collect();
        let first: Vec<PreparedParts> = stacks.iter().map(|s| draw(pan, s)).collect();
        for _frame in 0..10 {
            answers.lock().unwrap().begin_frame(VIEW);
            for (stack, first) in stacks.iter().zip(&first) {
                assert_eq!(&draw(pan, stack), first);
            }
        }
        assert_eq!(asked.get(), 100);
        // An equal stack read anew (the game builds its view every draw) is the same stack.
        let mut named = StackView::new("t:pan", 1);
        named.patch.insert(
            "minecraft:custom_name".into(),
            Some(serde_json::json!({"text": "Pan", "bold": true})),
        );
        let mut renamed = StackView::new("t:pan", 1);
        renamed.patch.insert(
            "minecraft:custom_name".into(),
            Some(serde_json::json!({"bold": true, "text": "Pan"})),
        );
        assert_eq!(draw(pan, &named), draw(pan, &renamed));
        assert_eq!(asked.get(), 101);
        assert_eq!(count(draw(pot, &stacks[0])), 1);
        assert_eq!(asked.get(), 102);
        // The next frame draws only the first stack: the others are asked again after it.
        answers.lock().unwrap().begin_frame(VIEW);
        assert_eq!(draw(pan, &stacks[0]), first[0]);
        answers.lock().unwrap().begin_frame(VIEW);
        assert_eq!(draw(pan, &stacks[0]), first[0]);
        assert_eq!(asked.get(), 102);
        assert_eq!(count(draw(pan, &stacks[1])), 2);
        assert_eq!(asked.get(), 103);
        assert_eq!(answers.lock().unwrap().kept.len(), 2);
        // Splitscreen: two views draw one after another, each its own stack, and neither's is
        // dropped by the other's frame.
        for _frame in 0..10 {
            answers.lock().unwrap().begin_frame(VIEW);
            assert_eq!(draw(pan, &stacks[0]), first[0]);
            answers.lock().unwrap().begin_frame(VIEW + 1);
            assert_eq!(count(draw(pan, &stacks[2])), 3);
        }
        assert_eq!(asked.get(), 104);
        answers.lock().unwrap().kept.clear();
        draw(pan, &stacks[0]);
        assert_eq!(asked.get(), 105);
    }

    /// An `Err`, a panic, 257 parts and a transform that isn't finite each refuse the answer
    /// whole, and the renderer isn't asked again until resources reload.
    #[test]
    fn a_failing_renderer_is_refused_whole_and_asked_no_more_until_reload() {
        let nan = SpecialModelPart::new("t:item/a").translated([f32::NAN, 0.0, 0.0]);
        let failures: [Box<dyn Fn() -> Result<Vec<SpecialModelPart>, String>>; 4] = [
            Box::new(|| Err("no pan".into())),
            Box::new(|| panic!("the pan fell")),
            Box::new(|| {
                Ok(vec![
                    SpecialModelPart::new("t:item/a");
                    MAX_SPECIAL_MODEL_PARTS + 1
                ])
            }),
            Box::new(move || Ok(vec![SpecialModelPart::new("t:item/b"), nan.clone()])),
        ];
        for fail in failures {
            let resolved = renderer();
            assert_eq!(guarded("t:pan", "t:pan", &resolved, fail), None);
            let mut asked = false;
            assert_eq!(
                guarded("t:pan", "t:pan", &resolved, || {
                    asked = true;
                    Ok(Vec::new())
                }),
                None
            );
            assert!(!asked, "a failed renderer is asked again before reload");
            resolved.failed.store(false, Ordering::Relaxed);
            assert_eq!(
                guarded("t:pan", "t:pan", &resolved, || Ok(Vec::new())),
                Some(Vec::new())
            );
        }
        let full = vec![SpecialModelPart::new("t:item/a"); MAX_SPECIAL_MODEL_PARTS];
        assert_eq!(
            guarded("t:pan", "t:pan", &renderer(), || Ok(full)).map(|parts| parts.len()),
            Some(MAX_SPECIAL_MODEL_PARTS)
        );
    }

    #[test]
    fn frame_policy_reextracts_each_frame_and_preserves_layer_item_transform() {
        use std::sync::atomic::AtomicU32;

        struct Animated {
            calls: AtomicU32,
        }
        impl SpecialModelRenderer for Animated {
            fn extract(
                &self,
                _: &dyn ClientHost,
                _: &mod_api::ItemStack,
                _: &Tag,
            ) -> Result<Vec<SpecialModelPart>, String> {
                let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
                let transform = mod_api::ItemModelTransform::new(
                    [15.0 * n as f32, 30.0, 45.0],
                    [0.1, 0.2, 0.3],
                    [0.5; 3],
                );
                Ok(vec![
                    SpecialModelPart::new("t:item/blade").with_item_transform(transform),
                ])
            }
        }

        crate::game::api_values::prepare_stack_boundary_tests();
        const VIEW: usize = 1;
        let mut registry = mod_api::SpecialModelRendererRegistry::default();
        mod_api::SpecialModelRenderers::register_with_context(
            &mut registry,
            "t:animated".into(),
            SpecialModelContext::FRAME,
            Arc::new(Animated {
                calls: AtomicU32::new(0),
            }),
        );
        let (mut renderers, _) = registry.into_renderers_with_context();
        let (context, renderer) = renderers.remove("t:animated").unwrap();
        assert_eq!(context, SpecialModelContext::FRAME);
        let resolved = Resolved::new(renderer);
        let store = Mutex::<Answers>::default();
        let config = Arc::new(Tag::Compound(Default::default()));
        let stack = StackView::new("minecraft:stick", 1);
        let host = mod_api::testing::FakeHost::default();

        let draw = || {
            let prepared = parts_with(
                "t:animated",
                context,
                &resolved,
                &store,
                &host,
                &config,
                &stack,
                |parts| PreparedParts(Arc::new(parts.to_vec())),
            )
            .unwrap();
            prepared
                .0
                .downcast_ref::<Vec<SpecialPart>>()
                .unwrap()
                .clone()
        };

        let frame1 = draw();
        assert_eq!(frame1.len(), 1);
        let t1 = frame1[0]
            .item_transform
            .as_ref()
            .expect("layer item transform");
        assert_eq!(t1.rotation, [15.0, 30.0, 45.0]);
        assert_eq!(t1.translation, [0.1, 0.2, 0.3]);
        assert_eq!(t1.scale, [0.5; 3]);
        assert_eq!(draw(), frame1, "reused within the same frame");

        store.lock().unwrap().begin_frame(VIEW);
        let frame2 = draw();
        assert_eq!(
            frame2[0].item_transform.as_ref().unwrap().rotation,
            [30.0, 30.0, 45.0],
            "re-extracted on the next frame"
        );

        store.lock().unwrap().begin_frame(VIEW);
        let frame3 = draw();
        assert_eq!(
            frame3[0].item_transform.as_ref().unwrap().rotation,
            [45.0, 30.0, 45.0],
            "re-extracted on every subsequent frame"
        );

        let bad = SpecialModelPart::new("t:item/blade").with_item_transform(
            mod_api::ItemModelTransform::new([f32::NAN, 0.0, 0.0], [0.0; 3], [1.0; 3]),
        );
        assert!(checked(&[bad]).is_err());
    }
}
