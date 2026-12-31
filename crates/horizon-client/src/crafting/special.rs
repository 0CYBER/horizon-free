use super::*;

impl Special {
    /// The ingredients this recipe tests against its grid.
    pub(super) fn ingredients(&self) -> Vec<&Ingredient> {
        match self {
            Self::BannerDuplicate { banner, .. } => vec![banner],
            Self::ShieldDecoration { banner, target, .. } => vec![banner, target],
            Self::Transmute {
                input, material, ..
            } => vec![input, material],
            Self::Dye { target, dye, .. } => vec![target, dye],
            Self::Imbue {
                source, material, ..
            } => vec![source, material],
            Self::BookCloning {
                source, material, ..
            } => vec![source, material],
            Self::FireworkRocket {
                shell, fuel, star, ..
            } => vec![shell, fuel, star],
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                ..
            } => {
                let mut ingredients = vec![dye, fuel, trail, twinkle];
                ingredients.extend(shapes.iter().map(|(_, ingredient)| ingredient));
                ingredients
            }
            Self::FireworkStarFade { dye, target, .. } => vec![dye, target],
            Self::MapExtending { map, material, .. } => vec![map, material],
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                ..
            } => vec![back, left, right, front],
            Self::RepairItem => Vec::new(),
        }
    }
    /// The result template, for the recipes that name one.
    pub(super) fn result(&self) -> Option<&Template> {
        match self {
            Self::BannerDuplicate { result, .. }
            | Self::ShieldDecoration { result, .. }
            | Self::Transmute { result, .. }
            | Self::Dye { result, .. }
            | Self::Imbue { result, .. }
            | Self::BookCloning { result, .. }
            | Self::FireworkRocket { result, .. }
            | Self::FireworkStar { result, .. }
            | Self::FireworkStarFade { result, .. }
            | Self::MapExtending { result, .. }
            | Self::DecoratedPot { result, .. } => Some(result),
            Self::RepairItem => None,
        }
    }
    /// A data projection of this parse; concrete outputs still use `craft`.
    pub(super) fn rule(&self) -> crate::crafting::RecipeRule {
        use crate::crafting::RecipeRule as Rule;
        match self {
            Self::BannerDuplicate { banner, result } => Rule::BannerDuplicate {
                banner: banner.clone(),
                result: result.view(),
            },
            Self::ShieldDecoration {
                banner,
                target,
                result,
            } => Rule::ShieldDecoration {
                banner: banner.clone(),
                target: target.clone(),
                result: result.view(),
            },
            Self::Transmute {
                input,
                material,
                min,
                max,
                add_count,
                result,
            } => Rule::Transmute {
                input: input.clone(),
                material: material.clone(),
                min: *min,
                max: *max,
                add_count: *add_count,
                result: result.view(),
            },
            Self::Dye {
                target,
                dye,
                result,
            } => Rule::Dye {
                target: target.clone(),
                dye: dye.clone(),
                result: result.view(),
            },
            Self::Imbue {
                source,
                material,
                result,
            } => Rule::Imbue {
                source: source.clone(),
                material: material.clone(),
                result: result.view(),
            },
            Self::BookCloning {
                source,
                material,
                min,
                max,
                result,
            } => Rule::BookCloning {
                source: source.clone(),
                material: material.clone(),
                min: *min,
                max: *max,
                result: result.view(),
            },
            Self::FireworkRocket {
                shell,
                fuel,
                star,
                result,
            } => Rule::FireworkRocket {
                shell: shell.clone(),
                fuel: fuel.clone(),
                star: star.clone(),
                result: result.view(),
            },
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                result,
            } => Rule::FireworkStar {
                dye: dye.clone(),
                fuel: fuel.clone(),
                trail: trail.clone(),
                twinkle: twinkle.clone(),
                shapes: shapes
                    .iter()
                    .map(|(shape, ingredient)| {
                        crate::crafting::FireworkShapeIngredient::new(*shape, ingredient.clone())
                    })
                    .collect(),
                result: result.view(),
            },
            Self::FireworkStarFade {
                dye,
                target,
                result,
            } => Rule::FireworkStarFade {
                dye: dye.clone(),
                target: target.clone(),
                result: result.view(),
            },
            Self::MapExtending {
                map,
                material,
                result,
            } => Rule::MapExtending {
                map: map.clone(),
                material: material.clone(),
                result: result.view(),
            },
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                result,
            } => Rule::DecoratedPot {
                back: back.clone(),
                left: left.clone(),
                right: right.clone(),
                front: front.clone(),
                result: result.view(),
            },
            Self::RepairItem => Rule::RepairItem,
        }
    }
    /// The recipe-book displays of a learnable (non-custom) crafting recipe:
    /// its layout, its result as the button shows it, and every stack the
    /// result display cycles through when it is more than that one
    /// (`SlotDisplay.resolveForStacks`).
    pub fn book_displays(&self, items: &Items) -> Vec<BookDisplay> {
        use crate::recipe_book::Display;
        let first_of =
            |all: &Vec<ItemStack>, single: ItemStack| all.first().cloned().unwrap_or(single);
        let shown = |display, result, variants| BookDisplay {
            display,
            result,
            variants,
            stacks: Vec::new(),
        };
        match self {
            Self::Transmute {
                input,
                material,
                min,
                max,
                add_count,
                result,
            } => (*min..=*max)
                .map(|n| {
                    let mut ingredients = vec![input.clone()];
                    ingredients.extend(std::iter::repeat_n(material.clone(), n));
                    let mut made = result.create();
                    if *add_count {
                        made.count += n as u32;
                    }
                    // The result keeps the input's item: any item of the ingredient.
                    let all: Vec<ItemStack> = if result.item.is_none() {
                        input
                            .order
                            .iter()
                            .map(|item| {
                                let mut stack = made.clone();
                                stack.item = Arc::from(item.as_str());
                                stack
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    shown(Display::Shapeless(ingredients), first_of(&all, made), all)
                })
                .collect(),
            Self::Dye {
                target,
                dye,
                result,
            } => {
                // DyedSlotDemo: the targets cycle fastest, 16 stacks at most.
                let all = crate::recipe_book::dyed_recipe_preview(target, dye, result, items);
                vec![shown(
                    Display::Shapeless(vec![target.clone(), dye.clone()]),
                    first_of(&all, result.create()),
                    all,
                )]
            }
            Self::Imbue {
                source,
                material,
                result,
            } => {
                let cells = (0..9)
                    .map(|i| Some(if i == 4 { source } else { material }.clone()))
                    .collect();
                // Any potion's tipped arrow.
                let potions = |item: ItemStack| -> Vec<ItemStack> {
                    crate::brewing::all_potions()
                        .map(|p| item.clone().with_potion(&p.namespaced_id()))
                        .collect()
                };
                let all = potions(result.create());
                // The source ingredient is shown as a lingering potion of each kind.
                let lingering = source
                    .order
                    .iter()
                    .flat_map(|item| potions(ItemStack::new(item, 1)))
                    .collect();
                vec![BookDisplay {
                    stacks: vec![(4, lingering)],
                    ..shown(
                        Display::Shaped {
                            width: 3,
                            height: 3,
                            cells,
                        },
                        first_of(&all, result.create()),
                        all,
                    )
                }]
            }
            _ => Vec::new(),
        }
    }
}

/// One recipe-book display of a special recipe.
pub struct BookDisplay {
    pub display: crate::recipe_book::Display,
    /// The result as the button shows it (the first of `variants`).
    pub result: ItemStack,
    /// Every stack the result display cycles through; empty for one stack.
    pub variants: Vec<ItemStack>,
    /// Ingredients shown as other stacks than their items, by index in
    /// `Entry::requirements`.
    pub stacks: Vec<(usize, Vec<ItemStack>)>,
}

impl Special {
    /// `Recipe.matches`.
    pub(super) fn matches(&self, ctx: &Context, input: &Input, stacks: &[&ItemStack]) -> bool {
        use crate::banner;
        match self {
            Self::BannerDuplicate { banner: ing, .. } => {
                if stacks.len() != 2 {
                    return false;
                }
                let mut color = None;
                let (mut target, mut source) = (false, false);
                for s in stacks {
                    let Some(this) =
                        banner::banner_color(&s.item).filter(|_| ing.test_in(ctx.context, s))
                    else {
                        return false;
                    };
                    match color {
                        None => color = Some(this),
                        Some(c) if c != this => return false,
                        _ => {}
                    }
                    let layers = banner::layers(s).len();
                    if layers > banner::MAX_LAYERS {
                        return false;
                    }
                    let seen = if layers > 0 { &mut source } else { &mut target };
                    if *seen {
                        return false;
                    }
                    *seen = true;
                }
                source && target
            }
            Self::ShieldDecoration {
                banner: ing,
                target: tgt,
                ..
            } => {
                if stacks.len() != 2 {
                    return false;
                }
                let (mut patterned, mut clear) = (false, false);
                for s in stacks {
                    if ing.test_in(ctx.context, s) && banner::banner_color(&s.item).is_some() {
                        if patterned {
                            return false;
                        }
                        patterned = true;
                    } else {
                        if !tgt.test_in(ctx.context, s) || clear || !banner::layers(s).is_empty() {
                            return false;
                        }
                        clear = true;
                    }
                }
                patterned && clear
            }
            Self::Transmute {
                input: base,
                material,
                min,
                max,
                add_count,
                result,
            } => {
                let n = stacks.len();
                if n < min + 1 || n > max + 1 {
                    return false;
                }
                let mut found: Option<&ItemStack> = None;
                let mut materials = 0;
                for s in stacks {
                    if base.test_in(ctx.context, s) {
                        if found.is_some() {
                            return false;
                        }
                        found = Some(s);
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return false;
                        }
                        materials += 1;
                        if materials > *max {
                            return false;
                        }
                    }
                }
                let Some(found) = found else {
                    return false;
                };
                if materials < *min || materials > *max {
                    return false;
                }
                let count = if *add_count {
                    materials as u32 + result.count
                } else {
                    result.count
                };
                if count != 1 {
                    return true;
                }
                let made = result.over(found, 0);
                made.count <= ctx.max_stack(&made) && !made.same_item_same_components(found)
            }
            Self::Dye { target, dye, .. } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_target, mut has_dyes) = (false, false);
                for s in stacks {
                    if target.test_in(ctx.context, s) {
                        if has_target {
                            return false;
                        }
                        has_target = true;
                    } else {
                        if !dye.test_in(ctx.context, s) || ctx.dye(s).is_none() {
                            return false;
                        }
                        has_dyes = true;
                    }
                }
                has_dyes && has_target
            }
            Self::Imbue {
                source, material, ..
            } => {
                if input.width != 3 || input.height != 3 || stacks.len() != 9 {
                    return false;
                }
                (0..3).all(|y| {
                    (0..3).all(|x| {
                        let ing = if x == 1 && y == 1 { source } else { material };
                        input.get(x, y).is_some_and(|s| ing.test_in(ctx.context, s))
                    })
                })
            }
            Self::BookCloning {
                source,
                material,
                min,
                max,
                ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_material, mut has_source) = (false, false);
                for s in stacks {
                    if source.test_in(ctx.context, s) {
                        let Some(book) = s.data().and_then(|d| d.written.as_ref()) else {
                            return false;
                        };
                        let generation = i32::from(book.generation);
                        if generation < *min || generation > *max || has_source {
                            return false;
                        }
                        has_source = true;
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return false;
                        }
                        has_material = true;
                    }
                }
                has_source && has_material
            }
            Self::FireworkRocket {
                shell, fuel, star, ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let mut has_shell = false;
                let mut fuels = 0;
                for s in stacks {
                    if shell.test_in(ctx.context, s) {
                        if has_shell {
                            return false;
                        }
                        has_shell = true;
                    } else if fuel.test_in(ctx.context, s) {
                        fuels += 1;
                        if fuels > 3 {
                            return false;
                        }
                    } else if !star.test_in(ctx.context, s) {
                        return false;
                    }
                }
                has_shell && fuels >= 1
            }
            Self::FireworkStar {
                dye,
                fuel,
                trail,
                twinkle,
                shapes,
                ..
            } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_fuel, mut has_dye, mut has_shape) = (false, false, false);
                let (mut has_trail, mut has_twinkle) = (false, false);
                for s in stacks {
                    if twinkle.test_in(ctx.context, s) {
                        if has_twinkle {
                            return false;
                        }
                        has_twinkle = true;
                    } else if trail.test_in(ctx.context, s) {
                        if has_trail {
                            return false;
                        }
                        has_trail = true;
                    } else if fuel.test_in(ctx.context, s) {
                        if has_fuel {
                            return false;
                        }
                        has_fuel = true;
                    } else if dye.test_in(ctx.context, s) && ctx.dye(s).is_some() {
                        has_dye = true;
                    } else {
                        if !shapes.iter().any(|(_, ing)| ing.test_in(ctx.context, s)) || has_shape {
                            return false;
                        }
                        has_shape = true;
                    }
                }
                has_fuel && has_dye
            }
            Self::FireworkStarFade { dye, target, .. } => {
                if stacks.len() < 2 {
                    return false;
                }
                let (mut has_dye, mut has_target) = (false, false);
                for s in stacks {
                    if dye.test_in(ctx.context, s) && ctx.dye(s).is_some() {
                        has_dye = true;
                    } else {
                        if !target.test_in(ctx.context, s) || has_target {
                            return false;
                        }
                        has_target = true;
                    }
                }
                has_target && has_dye
            }
            Self::MapExtending { map, material, .. } => {
                if input.width != 3 || input.height != 3 || stacks.len() != 9 {
                    return false;
                }
                let ring = (0..3).all(|y| {
                    (0..3).all(|x| {
                        let ing = if x == 1 && y == 1 { map } else { material };
                        input.get(x, y).is_some_and(|s| ing.test_in(ctx.context, s))
                    })
                });
                if !ring {
                    return false;
                }
                stacks
                    .iter()
                    .find_map(|s| s.data().and_then(|d| d.map_id))
                    .and_then(|id| (ctx.map_scale)(id))
                    .is_some_and(|scale| scale < 4)
            }
            Self::DecoratedPot {
                back,
                left,
                right,
                front,
                ..
            } => {
                input.width == 3
                    && input.height == 3
                    && stacks.len() == 4
                    && input
                        .get(1, 0)
                        .is_some_and(|s| back.test_in(ctx.context, s))
                    && input
                        .get(0, 1)
                        .is_some_and(|s| left.test_in(ctx.context, s))
                    && input
                        .get(2, 1)
                        .is_some_and(|s| right.test_in(ctx.context, s))
                    && input
                        .get(1, 2)
                        .is_some_and(|s| front.test_in(ctx.context, s))
            }
            Self::RepairItem => repair_item::pair(ctx, stacks).is_some(),
        }
    }
    /// `Recipe.assemble`; None is the empty stack.
    pub(super) fn assemble(
        &self,
        ctx: &Context,
        input: &Input,
        stacks: &[&ItemStack],
    ) -> Option<ItemStack> {
        use crate::banner;
        let made = match self {
            Self::BannerDuplicate { result, .. } => {
                let source = stacks
                    .iter()
                    .find(|s| (1..=banner::MAX_LAYERS).contains(&banner::layers(s).len()))?;
                // TransmuteRecipe.createWithOriginalComponents: the source's components.
                result.over(source, 0)
            }
            Self::ShieldDecoration {
                banner: ing,
                target,
                result,
            } => {
                let (mut banner_stack, mut shield) = (None, None);
                for s in stacks {
                    if ing.test_in(ctx.context, s) && banner::banner_color(&s.item).is_some() {
                        banner_stack = Some(*s);
                    } else if target.test_in(ctx.context, s) {
                        shield = Some(*s);
                    }
                }
                let (banner_stack, shield) = (banner_stack?, shield?);
                let mut out = result.over(shield, 0);
                let data = out.data_mut();
                data.other.retain(|(key, _)| {
                    key != "!minecraft:base_color" && key != "!minecraft:banner_patterns"
                });
                data.banner_patterns = banner::layers(banner_stack).to_vec();
                data.base_color = banner::banner_color(&banner_stack.item).map(Arc::from);
                out
            }
            Self::Transmute {
                input: base,
                material,
                add_count,
                result,
                ..
            } => {
                if *add_count {
                    let mut materials = 0;
                    let mut found = None;
                    for s in stacks {
                        if base.test_in(ctx.context, s) {
                            found = Some(*s);
                        } else if material.test_in(ctx.context, s) {
                            materials += 1;
                        }
                    }
                    result.over(found?, materials)
                } else {
                    let s = stacks.iter().find(|s| base.test_in(ctx.context, s))?;
                    result.over(s, 0)
                }
            }
            Self::Dye {
                target,
                dye,
                result,
            } => {
                let mut dyes = Vec::new();
                let mut target_stack: Option<&ItemStack> = None;
                for s in stacks {
                    if target.test_in(ctx.context, s) {
                        if target_stack.is_some() {
                            return None;
                        }
                        target_stack = Some(s);
                    } else {
                        if !dye.test_in(ctx.context, s) {
                            return None;
                        }
                        // getOrDefault(DYE, WHITE)
                        dyes.push(ctx.dye(s).unwrap_or(0));
                    }
                }
                let target_stack = target_stack?;
                if dyes.is_empty() {
                    return None;
                }
                let current = target_stack.data().and_then(|d| d.dyed_color);
                let mut out = result.over(target_stack, 0);
                out.data_mut().dyed_color = Some(apply_dyes(current, &dyes));
                out
            }
            Self::Imbue { result, .. } => {
                let source = input.get(1, 1)?;
                let mut out = result.create();
                // ImbueRecipe copies the source's effective POTION_CONTENTS, including
                // absence, over the result template. No other source component follows it.
                let key = JavaString::from("minecraft:potion_contents");
                let removed = JavaString::from("!minecraft:potion_contents");
                let contents = crate::item_data::effective_components(
                    source,
                    ctx.recipes.prototypes.get(&*source.item),
                )
                .remove(&key);
                let mut patch = [match contents {
                    Some(value) => (key, value),
                    None => (removed, Tag::Compound(Default::default())),
                }]
                .into_iter()
                .collect();
                // Normalize only the replacement against the result's prototype.
                // Re-encoding the whole template would elide unrelated explicit
                // empty values using vanilla defaults, rather than loaded ones.
                if let Some(prototype) = ctx.recipes.prototypes.get(&*out.item) {
                    crate::item_data::prototype_patch(&mut patch, prototype);
                }
                let (_, extra) = crate::item_data::decode_components(Some(&Tag::Compound(patch)));
                let potion = extra.map_or_else(StackData::default, Arc::unwrap_or_clone);
                let data = out.data_mut();
                data.set_other(
                    "minecraft:potion_contents",
                    potion.other("minecraft:potion_contents").cloned(),
                );
                data.set_other(
                    "!minecraft:potion_contents",
                    potion.other("!minecraft:potion_contents").cloned(),
                );
                data.potion = potion.potion;
                data.potion_extra = potion.potion_extra;
                out
            }
            Self::BookCloning {
                source,
                material,
                result,
                ..
            } => {
                let mut copies = 0u32;
                let mut book: Option<&ItemStack> = None;
                for s in stacks {
                    if source.test_in(ctx.context, s)
                        && s.data().is_some_and(|d| d.written.is_some())
                    {
                        if book.is_some() {
                            return None;
                        }
                        book = Some(s);
                    } else {
                        if !material.test_in(ctx.context, s) {
                            return None;
                        }
                        copies += 1;
                    }
                }
                let book = book?;
                // count - 1 can be -1 when no material was seen; matches() ensures one.
                let mut out = result.over(book, copies.saturating_sub(1));
                if let Some(w) = out.data_mut().written.as_mut() {
                    w.generation += 1;
                }
                out
            }
            Self::FireworkRocket {
                fuel, star, result, ..
            } => {
                let mut explosions = Vec::new();
                let mut fuels = 0u8;
                for s in stacks {
                    if fuel.test_in(ctx.context, s) {
                        fuels += 1;
                    } else if star.test_in(ctx.context, s)
                        && let Some(e) = s.data().and_then(|d| d.firework_explosion.clone())
                    {
                        explosions.push(e);
                    }
                }
                let mut out = result.create();
                // A rocket's prototype is one flight and no explosions.
                if fuels != 1 || !explosions.is_empty() {
                    out.data_mut().fireworks = Some((fuels, explosions));
                }
                out
            }
            Self::FireworkStar {
                dye,
                trail,
                twinkle,
                shapes,
                result,
                ..
            } => {
                let mut shape = FireworkShape::SmallBall;
                let (mut has_twinkle, mut has_trail) = (false, false);
                let mut colors = Vec::new();
                for s in stacks {
                    if let Some((found, _)) =
                        shapes.iter().find(|(_, ing)| ing.test_in(ctx.context, s))
                    {
                        shape = *found;
                    } else if twinkle.test_in(ctx.context, s) {
                        has_twinkle = true;
                    } else if trail.test_in(ctx.context, s) {
                        has_trail = true;
                    } else if dye.test_in(ctx.context, s) {
                        colors.push(DYE_FIREWORK_COLORS[ctx.dye(s).unwrap_or(0)].1);
                    }
                }
                let mut out = result.create();
                out.data_mut().firework_explosion = Some(FireworkExplosion {
                    shape,
                    colors,
                    fade: Vec::new(),
                    trail: has_trail,
                    twinkle: has_twinkle,
                });
                out
            }
            Self::FireworkStarFade {
                dye,
                target,
                result,
            } => {
                let mut colors = Vec::new();
                let mut target_stack = None;
                for s in stacks {
                    if dye.test_in(ctx.context, s) {
                        colors.push(DYE_FIREWORK_COLORS[ctx.dye(s).unwrap_or(0)].1);
                    } else if target.test_in(ctx.context, s) {
                        target_stack = Some(*s);
                    }
                }
                let target_stack = target_stack?;
                if colors.is_empty() {
                    return None;
                }
                let mut out = result.over(target_stack, 0);
                let explosion = out.data_mut().firework_explosion.get_or_insert_default();
                explosion.fade = colors;
                out
            }
            Self::MapExtending { result, .. } => {
                let map = stacks
                    .iter()
                    .find(|s| s.data().is_some_and(|d| d.map_id.is_some()))?;
                let mut out = result.over(map, 0);
                out.data_mut().map_post_processing = Some(1);
                out
            }
            Self::DecoratedPot { result, .. } => {
                let side = |x, y| {
                    input.get(x, y).map(|s| ItemStack {
                        count: 1,
                        ..s.clone()
                    })
                };
                let mut out = result.create();
                let sides = [side(1, 0), side(0, 1), side(2, 1), side(1, 2)];
                if !crate::item_data::all_bricks(&sides) {
                    out.data_mut().pot_decorations = Some(Box::new(sides));
                }
                out
            }
            Self::RepairItem => repair_item::assemble(ctx, stacks)?,
        };
        let mut made = made;
        // The result is built with `set`, which keeps no value equal to the prototype.
        if let Some(prototype) = ctx.recipes.prototypes.get(&*made.item) {
            crate::item_data::drop_prototype_values(&mut made, prototype);
        }
        made.tidy();
        // ItemStackTemplate.validate (`ItemStack.validateStrict`): oversized
        // or broken (damage at max_damage) stacks become empty.
        let info = ctx.facts(&made);
        let max_damage = made.max_damage(info);
        let broken = max_damage > 0
            && made.effective_damage(info) >= max_damage
            && !made.carries_component(info, "minecraft:unbreakable");
        (made.count > 0 && made.count <= ctx.max_stack(&made) && !broken).then_some(made)
    }
}
