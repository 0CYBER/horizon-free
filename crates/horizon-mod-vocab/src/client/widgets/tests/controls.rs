use super::*;

#[test]
fn slider_release_falls_back_to_handled_for_an_older_sdk() {
    use crate::wire::revision_tests::{bytes, read};
    let release = Outcome::Settled(WidgetId(12));
    let old = bytes(&release, 8).unwrap();
    assert_eq!(read::<Outcome>(&old, 8).unwrap(), Outcome::Handled);
    let current = bytes(&release, 9).unwrap();
    assert_eq!(read::<Outcome>(&current, 9).unwrap(), release);
}

#[test]
fn overlapping_controls_keep_the_first_enabled_target_in_registration_order() {
    let mut group = Widgets::new();
    let rect = [8.0, 12.0, 64.0, 20.0];
    let first = group.add_button(Button::new(rect, Text::literal("First")));
    let second = group.add_button(Button::new(rect, Text::literal("Second")));
    let host = Fake::default();
    assert_eq!(
        group.mouse_pressed(&host, [12.0, 14.0], 0, 0),
        Outcome::Pressed(first)
    );
    group.mouse_released(0);
    group.button_mut(first).unwrap().active = false;
    assert_eq!(
        group.mouse_pressed(&host, [12.0, 14.0], 0, 0),
        Outcome::Pressed(second)
    );
}

#[test]
fn slider_changes_only_on_movement_and_settles_the_captured_drag_once() {
    let host = Fake::default();
    let mut group = Widgets::new();
    let slider = group.add_slider(Slider::new(
        [10.0, 10.0, 108.0],
        Text::literal("Pitch"),
        0.5,
    ));
    let check = group.add_checkbox(Checkbox::new(
        [10.0, 40.0, 108.0, 20.0],
        Text::literal("Live"),
        false,
    ));
    assert_eq!(
        group.mouse_pressed(&host, [64.0, 20.0], 0, 0),
        Outcome::Handled
    );
    assert_eq!(
        group.mouse_dragged(&host, [89.0, 40.0], 0),
        Outcome::Changed(slider)
    );
    assert_eq!(group.slider(slider).unwrap().value(), 0.75);
    assert_eq!(
        group.mouse_dragged(&host, [89.0, 90.0], 0),
        Outcome::Handled
    );
    assert_eq!(group.mouse_released(1), Outcome::Ignored);
    group.set_focus(&host, Some(check));
    assert_eq!(
        group.mouse_dragged(&host, [220.0, 20.0], 0),
        Outcome::Changed(slider)
    );
    assert_eq!(group.mouse_released(0), Outcome::Settled(slider));
    assert_eq!(group.slider(slider).unwrap().value(), 1.0);
    assert_eq!(group.mouse_released(0), Outcome::Ignored);
    assert_eq!(
        group.mouse_dragged(&host, [15.0, 20.0], 0),
        Outcome::Ignored
    );
    assert_eq!(group.focused(), Some(check));
    group.key_pressed(&host, "key.keyboard.tab", SHIFT);
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.right", 0),
        Outcome::Handled
    );
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.left", 0),
        Outcome::Changed(slider)
    );
    assert_eq!(group.slider(slider).unwrap().value(), 0.99);
    assert_eq!(group.mouse_released(0), Outcome::Ignored);
    group.key_pressed(&host, "key.keyboard.space", 0);
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.left", 0),
        Outcome::Ignored
    );
    assert!(!group.slider_mut(slider).unwrap().set_value(f32::NAN));
    assert_eq!(group.slider(slider).unwrap().value(), 0.99);
}

#[test]
fn typed_selection_wraps_cycles_skips_decoration_and_reveals_keyboard_rows() {
    let host = Fake::default();
    let mut group = Widgets::new();
    let rect = [10.0, 10.0, 108.0, 20.0];
    group.add_label(Label::new(
        rect,
        Text::literal("Options"),
        crate::LabelLayout::Wrap,
    ));
    let check = group.add_checkbox(Checkbox::new(rect, Text::literal("Live"), false));
    let rect = [10.0, 40.0, 108.0, 20.0];
    assert!(CycleButton::new(rect, Vec::new(), 0).is_none());
    let cycle = group.add_cycle_button(
        CycleButton::new(rect, ["A", "B", "C"].map(Text::literal).into(), 0).unwrap(),
    );
    let list = group.add_selection_list(SelectionList::new(
        [10.0, 70.0, 108.0, 40.0],
        ["one", "two", "three", "four"].map(Text::literal).into(),
        20.0,
    ));
    group.key_pressed(&host, "key.keyboard.tab", 0);
    assert_eq!(group.focused(), Some(check));
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.space", 0),
        Outcome::Changed(check)
    );
    assert!(group.checkbox(check).unwrap().checked);
    assert_eq!(
        group.mouse_pressed(&host, [20.0, 50.0], 0, SHIFT),
        Outcome::Changed(cycle)
    );
    assert_eq!(group.cycle_button(cycle).unwrap().index(), 2);
    assert_eq!(
        group.mouse_scrolled([20.0, 50.0], [0.0, -1.0]),
        Outcome::Changed(cycle)
    );
    assert_eq!(group.cycle_button(cycle).unwrap().index(), 0);
    assert_eq!(
        group.mouse_scrolled([20.0, 80.0], [0.0, -2.0]),
        Outcome::Handled
    );
    assert_eq!(
        group.mouse_pressed(&host, [30.0, 74.0], 0, 0),
        Outcome::Changed(list)
    );
    assert_eq!(group.selection_list(list).unwrap().selected(), Some(1));
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.end", 0),
        Outcome::Changed(list)
    );
    assert_eq!(group.selection_list(list).unwrap().scroll(), 40.0);
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.enter", 0),
        Outcome::Submitted(list)
    );
    assert_eq!(
        group.mouse_pressed(&host, [115.0, 96.0], 0, 0),
        Outcome::Handled
    );
    group.mouse_dragged(&host, [115.0, 30.0], 0);
    assert_eq!(group.selection_list(list).unwrap().scroll(), 0.0);
    assert_eq!(group.selection_list(list).unwrap().selected(), Some(3));
    assert_eq!(group.mouse_released(0), Outcome::Handled);
    group.selection_list_mut(list).unwrap().set_active(false);
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.up", 0),
        Outcome::Ignored
    );
    assert_eq!(
        group.mouse_scrolled([20.0, 80.0], [0.0, -1.0]),
        Outcome::Ignored
    );
}

#[test]
fn panel_scrolling_transforms_children_clips_input_and_restores_the_parent_clip() {
    use crate::{GuiClipRefusal, WidgetFace};
    #[derive(Default)]
    struct View {
        clip: Option<[f32; 4]>,
        buttons: Vec<([f32; 4], Option<[f32; 4]>)>,
        sprites: Vec<[f32; 4]>,
    }
    impl DrawContext for View {
        fn widget_control(
            &mut self,
            _: [f32; 4],
            _: &Text,
            _: Option<&Text>,
            _: WidgetFace,
            _: WidgetState,
        ) -> Result<(), crate::TextFormError> {
            Ok(())
        }
        fn widget_button_with_sprites(
            &mut self,
            rect: [f32; 4],
            _: &Text,
            _: bool,
            _: bool,
            _: Option<&ButtonSprites>,
        ) -> Result<(), crate::TextFormError> {
            self.buttons.push((rect, self.clip));
            Ok(())
        }
        fn push_clip(&mut self, clip: [f32; 4]) -> Result<(), GuiClipRefusal> {
            self.clip = Some(clip);
            Ok(())
        }
        fn pop_clip(&mut self) -> Result<(), GuiClipRefusal> {
            self.clip.take().map(drop).ok_or(GuiClipRefusal::NoneOpen)
        }
        fn sprite(&mut self, _: &str, _: [f32; 4], dst: [f32; 4], _: Option<u32>) -> bool {
            self.sprites.push(dst);
            true
        }
    }
    let host = Fake::default();
    let mut group = Widgets::new();
    let panel = group.add_scroll_panel(ScrollPanel::new(
        [30.0, 40.0, 106.0, 40.0],
        Text::literal("Panel"),
        100.0,
    ));
    let child = group.add_button(Button::new(
        [0.0, 60.0, 100.0, 20.0],
        Text::literal("Child"),
    ));
    assert!(group.in_panel(panel, child));
    let image = Image::new(
        [150.0, 40.0, 20.0, 20.0],
        "test:logo",
        [0.0, 0.0, 40.0, 20.0],
    );
    group.add_image(image.clone());
    let icon = group.add_icon(Icon::new(
        Image {
            rect: [180.0, 40.0, 24.0, 24.0],
            ..image
        },
        Text::literal("Help"),
    ));
    let mut view = View::default();
    group.draw(&mut view, &host, [0.0; 2]).unwrap();
    assert!(view.buttons.is_empty());
    assert_eq!(group.visible_bounds(child), None);
    assert_eq!(
        view.sprites,
        [[150.0, 45.0, 20.0, 10.0], [182.0, 47.0, 20.0, 10.0]]
    );
    assert_eq!(
        group.mouse_pressed(&host, [31.0, 101.0], 0, 0),
        Outcome::Ignored
    );
    assert_eq!(
        group.mouse_pressed(&host, [181.0, 45.0], 0, 0),
        Outcome::Pressed(icon)
    );
    assert_eq!(
        group.mouse_scrolled([31.0, 60.0], [0.0, -3.0]),
        Outcome::Handled
    );
    group.draw(&mut view, &host, [31.0, 71.0]).unwrap();
    assert_eq!(group.visible_bounds(child), Some([30.0, 70.0, 100.0, 10.0]));
    assert_eq!(
        view.buttons,
        [([30.0, 70.0, 100.0, 20.0], Some([30.0, 40.0, 100.0, 40.0]))]
    );
    assert!(view.clip.is_none());
    assert_eq!(
        group.mouse_pressed(&host, [31.0, 81.0], 0, 0),
        Outcome::Ignored
    );
    assert_eq!(
        group.mouse_pressed(&host, [31.0, 79.0], 0, 0),
        Outcome::Pressed(child)
    );
    group.set_focus(&host, Some(panel));
    group.key_pressed(&host, "key.keyboard.home", 0);
    group.key_pressed(&host, "key.keyboard.tab", 0);
    assert_eq!(group.focused(), Some(child));
    assert_eq!(group.scroll_panel(panel).unwrap().scroll(), 40.0);
    assert_eq!(
        group.mouse_scrolled([31.0, 69.0], [0.0, 4.0]),
        Outcome::Handled
    );
    assert_eq!(
        group.key_pressed(&host, "key.keyboard.enter", 0),
        Outcome::Ignored
    );
    group.scroll_panel_mut(panel).unwrap().set_scroll(40.0);
    group.scroll_panel_mut(panel).unwrap().active = false;
    assert_eq!(
        group.mouse_pressed(&host, [31.0, 79.0], 0, 0),
        Outcome::Ignored
    );
}
