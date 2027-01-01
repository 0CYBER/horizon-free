use super::*;
use std::sync::{Arc, Weak};

/// Only the name of a plain block whose full tooltip had no detail lines.
/// Weak references distinguish reloads without keeping old packs alive.
pub(in crate::game) struct HoveredTooltip {
    item: Arc<str>,
    names: Weak<horizon_client::creative::Names>,
    language: Weak<horizon_client::lang::Language>,
    name: Text,
}

impl Game<'_> {
    /// Ordinary inventory slots only. Creative tabs, ghosts and special slot
    /// tooltips use their own paths. Recheck live inputs even on a hit.
    pub(super) fn hovered_slot_lines(&mut self, stack: &ItemStack) -> Vec<(Text, u32)> {
        use mod_api::{__private as hooks, HookId};
        if stack.extra.is_some()
            || stack.damage != 0
            || !stack.item.starts_with("minecraft:")
            || self.options_advanced_tooltips()
            || self.tooltip_text_hooks_listened()
            || hooks::listened(HookId::RenderTooltipPre)
            || hooks::listened(HookId::RenderTooltipTransform)
            || hooks::listened(HookId::RenderTooltipTexture)
            || hooks::item_listens(HookId::TooltipComponent, &stack.item)
            || hooks::item_listens(HookId::TooltipComponentDraw, &stack.item)
            || hooks::listened(HookId::ItemAttributeModifier)
            || hooks::listened(HookId::GetEnchantmentLevel)
            || hooks::item_listens(HookId::ItemName, &stack.item)
            || hooks::item_listens(HookId::Tooltip, &stack.item)
            || !hooks::tooltip_appenders().is_empty()
            || !self.items().get(&stack.item).is_some_and(|info| {
                info.block.is_some()
                    && info.modifiers.is_empty()
                    && info.entity_data.is_none()
                    && info.jukebox_song.is_none()
                    && !stack.carries_component(Some(info), "minecraft:container_loot")
            })
            || stack.item_name_text().is_some()
        {
            return self.stack_tooltip(stack);
        }
        let features = self
            .remote
            .as_ref()
            .map_or(&self.level.enabled_features, |r| &r.features);
        if horizon_client::item_tooltip::disabled_line(features, &|_| None).is_some() {
            return self.stack_tooltip(stack);
        }
        let Some(language) =
            horizon_client::lang::current().or_else(|| self.pack.names.fallback_language())
        else {
            return self.stack_tooltip(stack);
        };
        let names = Arc::downgrade(&self.pack.names);
        let language = Arc::downgrade(&language);
        if let Some(last) = &self.hovered_tooltip
            && last.item == stack.item
            && last.names.ptr_eq(&names)
            && last.language.ptr_eq(&language)
        {
            return vec![(last.name.clone(), self.rarity_color(stack))];
        }
        let lines = self.stack_tooltip(stack);
        if let [(name, _)] = lines.as_slice() {
            self.hovered_tooltip = Some(Box::new(HoveredTooltip {
                item: stack.item.clone(),
                names,
                language,
                name: name.clone(),
            }));
        }
        lines
    }
}

/// `Tooltip.MAX_WIDTH`.
const MAX_WIDTH: f32 = 170.0;

impl Game<'_> {
    /// `getEmptyBundleDescriptionTextHeight`'s lines: the empty bundle's description wrapped at
    /// the grid's width in this font.
    fn bundle_description_lines(&self) -> usize {
        let text =
            horizon_client::text::Text::translate("item.minecraft.bundle.empty.description", &[]);
        self.gui.atlas.font.split_lines(&text, 96.0).len()
    }

    /// `RenderTooltipEvent.Pre` for a tooltip of `lines` then `images`, hanging from `at`: the
    /// point a mod moved it to, `None` when one cancelled it. Only built when a mod listens.
    pub(in crate::game) fn tooltip_pre(
        &self,
        batch: &mut HudBatch,
        stack: Option<&ItemStack>,
        lines: &[(horizon_client::text::Text, u32)],
        images: &[TooltipImage],
        at: (f32, f32),
        screen: (f32, f32),
    ) -> Option<(f32, f32)> {
        if !mod_api::__private::listened(mod_api::HookId::RenderTooltipPre) {
            return Some(at);
        }
        let mut elements: Vec<TooltipElement> = lines
            .iter()
            .map(|(text, color)| {
                text.try_into_api()
                    .map(|text| TooltipElement::Text(text, *color))
            })
            .collect::<Result<_, _>>()
            .ok()?;
        elements.extend(images.iter().cloned().map(TooltipElement::Image));
        self.tooltip_pre_elements(batch, stack, &elements, at, screen)
    }
    pub(in crate::game) fn tooltip_pre_elements(
        &self,
        batch: &mut HudBatch,
        stack: Option<&ItemStack>,
        elements: &[TooltipElement],
        at: (f32, f32),
        screen: (f32, f32),
    ) -> Option<(f32, f32)> {
        let stack = stack.try_into_api().ok()?;
        let mut place = mod_api::TooltipPlace {
            x: at.0 as i32,
            y: at.1 as i32,
        };
        let before = place;
        let mut cancel = false;
        let mut draw = crate::game::host::draw::GameDrawContext::new(self, batch);
        self.native_render_tooltip_pre(mod_api::__private::RenderTooltipPreCall {
            draw: &mut draw,
            stack: stack.as_ref(),
            screen_width: screen.0 as i32,
            screen_height: screen.1 as i32,
            elements,
            place: &mut place,
            cancel: &mut cancel,
        });
        if cancel {
            return None;
        }
        Some(if place == before {
            at
        } else {
            (place.x as f32, place.y as f32)
        })
    }

    /// The scale and offset `render_tooltip_transform` answers for a tooltip of content box
    /// `[x, y, w, h]`, to draw it with [`HudBatch::draw_transformed`].
    pub(in crate::game) fn tooltip_transform(
        &self,
        stack: Option<&ItemStack>,
        [x, y, w, h]: [f32; 4],
        screen: (f32, f32),
    ) -> (f32, [f32; 2]) {
        let none = (1.0, [0.0; 2]);
        if !mod_api::__private::listened(mod_api::HookId::RenderTooltipTransform) {
            return none;
        }
        let Ok(stack) = stack.try_into_api() else {
            return none;
        };
        let (mut scale, mut offset) = none;
        self.native_render_tooltip_transform(mod_api::__private::RenderTooltipTransformCall {
            stack: stack.as_ref(),
            screen_width: screen.0 as i32,
            screen_height: screen.1 as i32,
            x: x as i32,
            y: y as i32,
            width: w as i32,
            height: h as i32,
            scale: &mut scale,
            offset: &mut offset,
        });
        if !(scale.is_finite() && scale > 0.0) {
            scale = 1.0;
        }
        if !offset.iter().all(|v| v.is_finite()) {
            offset = [0.0; 2];
        }
        (scale, offset)
    }

    /// A stack's tooltip: its ordered lines and a bundle's contents
    /// (`ClientBundleTooltip`: the 4 wide grid, the `+N` of what it leaves
    /// out, and the weight bar).
    pub(in crate::game) fn draw_stack_tooltip(
        &mut self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
    ) {
        self.draw_stack_tooltip_with(batch, stack, false, x, y, Vec::new());
    }
    /// [`Self::draw_stack_tooltip`] with its lines whole: a trade offer's stack and a text
    /// component's item draw theirs without `Tooltip.createForItem`
    /// (`GuiGraphicsExtractor.setTooltipForNextFrame(Font, ItemStack, int, int)`).
    pub(in crate::game) fn draw_unsplit_stack_tooltip(
        &mut self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
    ) {
        let lines = self.stack_tooltip_lines(stack, false, false);
        if lines.is_empty()
            && !horizon_client::item_tooltip::tooltip_display(stack, self.items().get(&stack.item))
                .name_visible(false)
        {
            return;
        }
        self.draw_item_tooltip(batch, stack, lines, (x, y), false);
    }
    /// [`Self::draw_stack_tooltip`] with `TooltipFlag.isCreative` set when
    /// `creative` (a creative tab's own slot), and `after_name` inserted from
    /// line 1, as the creative screen adds its tab names.
    pub(in crate::game) fn draw_stack_tooltip_with(
        &mut self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        creative: bool,
        x: f32,
        y: f32,
        after_name: Vec<(horizon_client::text::Text, u32)>,
    ) {
        let mut lines = self.stack_tooltip_lines(stack, false, creative);
        if lines.is_empty()
            && !horizon_client::item_tooltip::tooltip_display(stack, self.items().get(&stack.item))
                .name_visible(creative)
        {
            return;
        }
        let after_name_index = lines.len().min(1);
        lines.splice(after_name_index..after_name_index, after_name);
        self.draw_item_tooltip(batch, stack, lines, (x, y), true);
    }
    /// A tooltip of `lines` with `stack`'s images and style. `split` is
    /// `Tooltip.createForItem`: long lines wrap unless the stack's `split_lines` is false.
    pub(in crate::game) fn draw_item_tooltip(
        &mut self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        lines: Vec<(horizon_client::text::Text, u32)>,
        (x, y): (f32, f32),
        split: bool,
    ) {
        let split = split
            && horizon_client::item_tooltip::tooltip_display(stack, self.items().get(&stack.item))
                .split_lines();
        let mut component = None;
        self.native_tooltip_component(stack, &mut component);
        let images: Vec<TooltipImage> = tooltip_component_size(component)
            .and_then(|size| {
                Some(TooltipImage {
                    source: mod_api::TooltipImageSource::ItemPart(stack.try_into_api().ok()?),
                    size,
                })
            })
            .into_iter()
            .collect();
        let Some((elements, title_lines)) =
            self.gather_tooltip(stack, lines, images, (batch.width, batch.height), split)
        else {
            return;
        };
        if elements.is_empty() {
            return;
        }
        let screen = (batch.width, batch.height);
        let api_elements = elements
            .iter()
            .map(|e| match e {
                Element::Text(t, c) => t.try_into_api().map(|t| TooltipElement::Text(t, *c)),
                Element::Image(i) => Ok(TooltipElement::Image(i.clone())),
            })
            .collect::<Result<Vec<_>, _>>();
        let Ok(api_elements) = api_elements else {
            return;
        };
        let Some(at) = self.tooltip_pre_elements(batch, Some(stack), &api_elements, (x, y), screen)
        else {
            return;
        };
        let sizes: Vec<_> = elements
            .iter()
            .map(|e| match e {
                Element::Text(t, _) => [self.gui.atlas.font.width_text(t), 10.0],
                Element::Image(i) => i.size,
            })
            .collect();
        let (size, offsets) = layout(&sizes, title_lines);
        let (w, h) = (size[0].ceil(), size[1].ceil());
        let (x, y) = tooltip_position(at, screen, (w, h));
        let (scale, offset) = self.tooltip_transform(Some(stack), [x, y, w, h], screen);
        batch.draw_transformed([x, y], scale, offset, |batch| {
            self.tooltip_box(batch, Some(stack), x, y, w, h);
            passes(
                &elements,
                &offsets,
                [x, y],
                [w, h],
                |element, image_pass, origin, size| match (element, image_pass) {
                    (Element::Text(text, color), false) => {
                        batch.text_styled(
                            &self.gui.atlas,
                            text,
                            origin[0],
                            origin[1],
                            *color,
                            true,
                        );
                    }
                    (Element::Image(image), true) => {
                        self.draw_tooltip_image(batch, image, origin, size);
                    }
                    _ => {}
                },
            );
        });
    }

    fn draw_tooltip_image(
        &mut self,
        batch: &mut HudBatch,
        image: &TooltipImage,
        origin: [f32; 2],
        size: [f32; 2],
    ) {
        match &image.source {
            mod_api::TooltipImageSource::ItemPart(stack) => {
                self.draw_tooltip_item_part(batch, stack, origin, size);
            }
            mod_api::TooltipImageSource::Bundle(stack) => {
                let Ok(stack) = crate::game::api_values::stack_value(stack) else {
                    return;
                };
                if let Some(layout) = horizon_client::item_tooltip::bundle_tooltip(
                    self.items(),
                    &stack,
                    origin[0],
                    origin[1],
                    size[0],
                    self.bundle_description_lines(),
                ) {
                    self.draw_bundle_tooltip(batch, &layout);
                    self.draw_bundle_selected_name(batch, &layout, origin[0], origin[1], size[0]);
                }
            }
        }
    }
    fn draw_tooltip_item_part(
        &mut self,
        batch: &mut HudBatch,
        stack: &mod_api::ItemStack,
        origin: [f32; 2],
        size: [f32; 2],
    ) {
        let Ok(stack) = crate::game::api_values::stack_value(stack) else {
            return;
        };
        self.native_tooltip_component_draw(&stack, batch, origin, size);
    }

    /// `RenderTooltipEvent.GatherComponents` for an item's tooltip: the
    /// lines and the images the item's part answered go to
    /// `render_tooltip_gather_components` as one list. A mod's `max_width`
    /// wraps the lines (`Font.split`; unset, -1, leaves them as they are); an
    /// image a mod gave an invalid size is dropped, as an invalid answer of
    /// the part is. `None` when a mod cancelled it, so nothing is drawn.
    pub(super) fn gather_tooltip_components(
        &self,
        stack: &ItemStack,
        lines: Vec<(horizon_client::text::Text, u32)>,
        images: Vec<TooltipImage>,
        screen: (f32, f32),
    ) -> Option<Vec<Element>> {
        self.gather_tooltip(stack, lines, images, screen, false)
            .map(|(elements, _)| elements)
    }
    /// [`Self::gather_tooltip_components`] and how many elements end with the title, its first
    /// text (`Tooltip.linesBeforeExtraSpace`). With `split` a line wraps at vanilla's width where no
    /// mod set one (`Tooltip.toCharSequence`).
    pub(super) fn gather_tooltip(
        &self,
        stack: &ItemStack,
        lines: Vec<(horizon_client::text::Text, u32)>,
        images: Vec<TooltipImage>,
        (width, height): (f32, f32),
        split: bool,
    ) -> Option<(Vec<Element>, usize)> {
        let mut elements: Vec<TooltipElement> = lines
            .into_iter()
            .map(|(text, color)| {
                text.try_into_api()
                    .map(|text| TooltipElement::Text(text, color))
            })
            .collect::<Result<_, _>>()
            .ok()?;
        let index = usize::from(!elements.is_empty());
        let bundle = horizon_client::item_tooltip::bundle_tooltip(
            self.items(),
            stack,
            0.0,
            0.0,
            96.0,
            self.bundle_description_lines(),
        );
        let bundle = bundle
            .map(|layout| {
                stack.try_into_api().map(|stack| TooltipImage {
                    source: mod_api::TooltipImageSource::Bundle(stack),
                    size: [96.0, layout.height],
                })
            })
            .transpose()
            .ok()?;
        elements.splice(
            index..index,
            bundle.into_iter().chain(images).map(TooltipElement::Image),
        );
        let (mut max_width, mut cancel) = (-1, false);
        self.native_render_tooltip_gather_components(
            stack,
            width as i32,
            height as i32,
            &mut elements,
            &mut max_width,
            &mut cancel,
        );
        if cancel {
            return None;
        }
        let font = &self.gui.atlas.font;
        let mut result = Vec::new();
        let mut title_lines = None;
        let mut elements = elements.into_iter().peekable();
        while let Some(element) = elements.next() {
            match element {
                TooltipElement::Text(text, color) => {
                    let text = text.try_into_engine(&()).ok()?.resolve_legacy();
                    if max_width >= 0 {
                        result.extend(
                            font.split(&text, max_width as f32)
                                .into_iter()
                                .map(|line| Element::Text(line, color)),
                        );
                    } else if split && !text.is_empty() {
                        // Tooltip.toCharSequence joins messages with newlines after the title.
                        // A trailing space can wrap just before that newline, leaving a blank row.
                        let separator = title_lines.is_some()
                            && matches!(elements.peek(), Some(TooltipElement::Text(..)))
                            && text.chars().last().is_some_and(|(c, _)| c == ' ');
                        let text = if separator { text.append("\n") } else { text };
                        let mut rows = font.split_lines(&text, MAX_WIDTH);
                        if separator {
                            rows.pop(); // The next message supplies the row after the newline.
                        }
                        result.extend(rows.into_iter().map(|(line, _)| Element::Text(line, color)));
                    } else {
                        result.push(Element::Text(text, color));
                    }
                    title_lines.get_or_insert(result.len());
                }
                TooltipElement::Image(image) => {
                    if let Some(size) = tooltip_component_size(Some(image.size)) {
                        result.push(Element::Image(TooltipImage { size, ..image }));
                    }
                }
            }
        }
        Some((result, title_lines.unwrap_or(1)))
    }

    /// The plain lines of `stack`'s normal creative tooltip, mod edits
    /// included (`ItemTooltipEvent` while building, then
    /// `RenderTooltipEvent.GatherComponents`): what the creative search
    /// indexes when a mod reshapes tooltips. Empty when a mod cancels
    /// the tooltip - nothing of it is searchable then.
    pub(in crate::game) fn creative_search_tooltip_lines(&self, stack: &ItemStack) -> Vec<String> {
        let lines = self.stack_tooltip_lines(stack, false, true);
        match self.gather_tooltip_components(stack, lines, Vec::new(), (0.0, 0.0)) {
            Some(elements) => elements
                .into_iter()
                .filter_map(|e| match e {
                    Element::Text(text, _) => Some(text.plain()),
                    Element::Image(_) => None,
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// `Screen.getTooltipFromItem`, for the narrator: the lines' text.
    pub(in crate::game) fn tooltip_from_item(&self, stack: &ItemStack) -> Vec<String> {
        self.stack_tooltip_lines(stack, false, false)
            .iter()
            .map(|(line, _)| line.plain())
            .collect()
    }

    /// Whether a mod reshapes tooltip text, so the creative search must
    /// index the normal tooltip above rather than the exported lines.
    pub(in crate::game) fn tooltip_text_hooks_listened(&self) -> bool {
        use mod_api::HookId;
        [
            HookId::ItemTooltip,
            HookId::RenderTooltipGatherComponents,
            HookId::AddAttributeTooltips,
            HookId::GatherSkippedAttributeTooltips,
            HookId::FluidTooltip,
        ]
        .iter()
        .any(|h| mod_api::__private::listened(*h))
    }
}

pub(super) enum Element {
    Text(horizon_client::text::Text, u32),
    Image(TooltipImage),
}

fn passes<T>(
    elements: &[T],
    offsets: &[f32],
    origin: [f32; 2],
    size: [f32; 2],
    mut draw: impl FnMut(&T, bool, [f32; 2], [f32; 2]),
) {
    for image_pass in [false, true] {
        for (element, offset) in elements.iter().zip(offsets) {
            draw(element, image_pass, [origin[0], origin[1] + offset], size);
        }
    }
}

/// `GuiGraphicsExtractor.tooltip`: the box's size and each element's top, with 2 more pixels
/// after the first `title_lines` when something follows them.
fn layout(sizes: &[[f32; 2]], title_lines: usize) -> ([f32; 2], Vec<f32>) {
    let extra_space = title_lines > 0 && title_lines < sizes.len();
    let mut height = if extra_space { 0.0 } else { -2.0 };
    let mut width = 0.0_f32;
    let mut top = 0.0;
    let mut offsets = Vec::new();
    for (index, size) in sizes.iter().enumerate() {
        offsets.push(top);
        width = width.max(size[0]);
        height += size[1];
        let gap = extra_space && index + 1 == title_lines;
        top += size[1] + if gap { 2.0 } else { 0.0 };
    }
    ([width, height], offsets)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn rendered_image_callback_receives_whole_box() {
        use mod_api::{
            ClientHost, Hooks, ItemPart, ModEntry, Mods, Registrar,
            RenderTooltipGatherComponentsEvent, TooltipComponentDrawEvent, TooltipComponentEvent,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        static DRAWN: AtomicBool = AtomicBool::new(false);
        #[derive(Clone)]
        struct Image;
        #[mod_api::horizon_part]
        impl ItemPart for Image {
            fn tooltip_component(
                &self,
                _: &dyn ClientHost,
                _: &mut TooltipComponentEvent<'_>,
            ) -> Option<[f32; 2]> {
                Some([70.0, 16.0])
            }
            fn tooltip_component_draw(
                &self,
                _: &dyn ClientHost,
                event: &mut TooltipComponentDrawEvent<'_>,
            ) {
                assert_eq!(event.origin, [22.0, 20.0]);
                assert_eq!(event.size, [70.0, 46.0]);
                DRAWN.store(true, Ordering::Relaxed);
            }
        }
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let key = r.item_key("minecraft:stick");
                r.item_part(key, Image);
            }
            fn render_tooltip_gather_components(
                &self,
                _: &dyn ClientHost,
                event: &mut RenderTooltipGatherComponentsEvent<'_>,
            ) -> mod_api::Flow {
                assert!(matches!(event.elements[1], TooltipElement::Image(_)));
                let image = event.elements[1].clone();
                *event.elements = vec![
                    TooltipElement::Text(mod_api::Text::literal("A"), u32::MAX),
                    image,
                    TooltipElement::Text(mod_api::Text::literal("B"), u32::MAX),
                    TooltipElement::Text(mod_api::Text::literal("C"), u32::MAX),
                ];
                mod_api::Flow::Continue
            }
        }
        let mods: Mods = vec![ModEntry::new("image", Box::new(Mod))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                DRAWN.store(false, Ordering::Relaxed);
                game.draw_stack_tooltip(
                    &mut HudBatch::scratch([320, 240]),
                    &ItemStack::new("minecraft:stick", 1),
                    10.0,
                    20.0,
                );
                assert!(DRAWN.load(Ordering::Relaxed));
            });
        });
    }
    #[test]
    fn image_between_lines_draws_at_its_position_after_all_text() {
        let elements = [false, true, false, false];
        let mut calls = Vec::new();
        passes(
            &elements,
            &[0.0, 12.0, 28.0, 38.0],
            [4.0, 8.0],
            [70.0, 46.0],
            |e, image, at, size| match (e, image) {
                (false, false) => calls.push((false, at, size)),
                (true, true) => calls.push((true, at, size)),
                _ => {}
            },
        );
        assert_eq!(
            calls,
            vec![
                (false, [4.0, 8.0], [70.0, 46.0]),
                (false, [4.0, 36.0], [70.0, 46.0]),
                (false, [4.0, 46.0], [70.0, 46.0]),
                (true, [4.0, 20.0], [70.0, 46.0])
            ]
        );
    }

    #[test]
    fn mixed_box_measurements() {
        let sizes = [[70.0, 10.0], [12.0, 16.0], [30.0, 10.0], [40.0, 10.0]];
        assert_eq!(
            layout(&sizes, 1),
            ([70.0, 46.0], vec![0.0, 12.0, 28.0, 38.0])
        );
        assert_eq!(
            layout(&sizes, 0),
            ([70.0, 44.0], vec![0.0, 10.0, 26.0, 36.0])
        );
        assert_eq!(layout(&sizes[..1], 1).0, [70.0, 8.0]);
    }

    #[test]
    fn the_gap_follows_every_line_of_a_wrapped_title() {
        let sizes = [[70.0, 10.0]; 4];
        assert_eq!(
            layout(&sizes, 3),
            ([70.0, 40.0], vec![0.0, 10.0, 20.0, 32.0])
        );
        // A title alone has no gap, however many lines it takes.
        assert_eq!(
            layout(&sizes, 4),
            ([70.0, 38.0], vec![0.0, 10.0, 20.0, 30.0])
        );
    }
}

pub(super) fn draw_tooltip_box(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    items: &horizon_client::items::Items,
    stack: Option<&ItemStack>,
    texture: Option<&Identifier>,
    [background, border_top, border_bottom]: [u32; 3],
    [x, y, w, h]: [f32; 4],
) {
    // `AbstractContainerScreen`: without a mod's style, the stack's own
    // `minecraft:tooltip_style` component (or its item definition's default)
    // names it.
    let component_style = stack
        .and_then(|stack| stack.tooltip_style(items.get(&stack.item)))
        .and_then(|style| Identifier::parse(&style).ok());
    let style = texture.or(component_style.as_ref());
    if let Some(style) = style {
        let [background, frame] =
            horizon_client::ui::tooltip_style_sprites(style.namespace(), style.path());
        let sprites = [background.as_str(), frame.as_str()];
        if horizon_client::ui::tooltip_sprites(batch, atlas, sprites, [x, y, w, h]) {
            return;
        }
    }
    // `TooltipRenderUtil`: without a style, the default sprites, which resource packs
    // replace. Colours a mod changed keep the fills.
    if style.is_none()
        && [background, border_top, border_bottom] == [0xf0100010, 0x505000ff, 0x5028007f]
    {
        let sprites = [
            "gui/sprites/tooltip/background",
            "gui/sprites/tooltip/frame",
        ];
        if horizon_client::ui::tooltip_sprites(batch, atlas, sprites, [x, y, w, h]) {
            return;
        }
    }
    let convert = |color: u32| {
        let [a, r, g, b] = color.to_be_bytes();
        rgba(r, g, b, a)
    };
    let (background, border_top, border_bottom) = (
        convert(background),
        convert(border_top),
        convert(border_bottom),
    );
    batch.fill(atlas, x - 3.0, y - 4.0, w + 6.0, 1.0, background);
    batch.fill(atlas, x - 3.0, y + h + 3.0, w + 6.0, 1.0, background);
    batch.fill(atlas, x - 4.0, y - 3.0, w + 8.0, h + 6.0, background);
    batch.fill(atlas, x - 3.0, y - 3.0, w + 6.0, 1.0, border_top);
    batch.fill(atlas, x - 3.0, y + h + 2.0, w + 6.0, 1.0, border_bottom);
    batch.fill_gradient(
        atlas,
        (x - 3.0, y - 2.0, 1.0, h + 4.0),
        border_top,
        border_bottom,
    );
    batch.fill_gradient(
        atlas,
        (x + w + 2.0, y - 2.0, 1.0, h + 4.0),
        border_top,
        border_bottom,
    );
}

#[cfg(test)]
#[path = "tooltip_bundle_tests.rs"]
mod bundle_tests;

#[cfg(test)]
#[path = "tooltip_transform_tests.rs"]
mod transform_tests;

#[cfg(test)]
#[path = "tooltip_wrap_tests.rs"]
mod wrap_tests;

#[cfg(test)]
#[path = "tooltip_event_tests.rs"]
mod event_tests;

#[cfg(test)]
#[path = "tooltip_style_tests.rs"]
mod tooltip_style_tests;
