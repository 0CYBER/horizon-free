//! F8 opens a screen of retained controls. Copy puts the first field's text in the second.
//! The scrolling panel previews a slider while dragging and records the last release separately.
//! Done (or Escape) closes it. The same source builds as a native mod and as a mod.wasm.

// ANCHOR: widget_screen
use mod_api::client::widgets::{
    Button, Checkbox, CycleButton, Label, Outcome, ScrollPanel, SelectionList, Slider, TextField,
    WidgetId, Widgets,
};
use mod_api::{
    ClientHost, ClientTickPreEvent, ControlPresentation, Flow, Hooks, InputKeyEvent, KeyAction,
    LabelLayout, ScreenCharTypedPreEvent, ScreenControlKind, ScreenControlsEvent,
    ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenMouseScrolledPreEvent, ScreenRenderPostEvent, Text,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The mod's id, which names its screen.
const ID: &str = "widget_example";

/// The screen's widgets and what each one is.
struct Screen {
    widgets: Widgets,
    from: WidgetId,
    to: WidgetId,
    copy: WidgetId,
    done: WidgetId,
    panel: WidgetId,
    slider: WidgetId,
    last_release: WidgetId,
    releases: u32,
}

impl Screen {
    /// The widgets, centred on a screen `width` GUI pixels wide.
    fn new(width: f32) -> Self {
        let x = (width / 2.0 - 100.0).floor();
        let mut widgets = Widgets::new();
        let from = widgets.add_text_field(TextField::new([x, 40.0, 200.0, 20.0], 64));
        let to = widgets.add_text_field(TextField::new([x, 70.0, 200.0, 20.0], 64));
        let copy = widgets.add_button(Button::new([x, 100.0, 98.0, 20.0], Text::literal("Copy")));
        let done = widgets.add_button(Button::new(
            [x + 102.0, 100.0, 98.0, 20.0],
            Text::literal("Done"),
        ));
        let panel = widgets.add_scroll_panel(ScrollPanel::new(
            [x, 130.0, 200.0, 96.0],
            Text::literal("Audio"),
            156.0,
        ));
        let slider = widgets.add_slider(Slider::new(
            [0.0, 0.0, 190.0],
            Text::literal("Preview: 50%"),
            0.5,
        ));
        let last_release = widgets.add_label(Label::new(
            [0.0, 22.0, 190.0, 12.0],
            Text::literal("No release yet"),
            LabelLayout::Ellipsis,
        ));
        let check = widgets.add_checkbox(Checkbox::new(
            [0.0, 36.0, 190.0, 20.0],
            Text::literal("Enabled"),
            true,
        ));
        let cycle = widgets.add_cycle_button(
            CycleButton::new(
                [0.0, 60.0, 190.0, 20.0],
                vec![Text::literal("Mono"), Text::literal("Stereo")],
                0,
            )
            .unwrap(),
        );
        let list = widgets.add_selection_list(SelectionList::new(
            [0.0, 84.0, 190.0, 72.0],
            ["Bass", "Flute", "Harp", "Bell", "Pling", "Chime"]
                .map(Text::literal)
                .into(),
            18.0,
        ));
        for child in [slider, last_release, check, cycle, list] {
            widgets.in_panel(panel, child);
        }
        Self {
            widgets,
            from,
            to,
            copy,
            done,
            panel,
            slider,
            last_release,
            releases: 0,
        }
    }

    fn resize(&mut self, width: f32) {
        let x = (width / 2.0 - 100.0).floor();
        for field in [self.from, self.to] {
            self.widgets.text_field_mut(field).unwrap().rect[0] = x;
        }
        self.widgets.button_mut(self.copy).unwrap().rect[0] = x;
        self.widgets.button_mut(self.done).unwrap().rect[0] = x + 102.0;
        self.widgets.scroll_panel_mut(self.panel).unwrap().rect[0] = x;
    }
}

/// The mod: its screen while it is open.
#[derive(Default)]
pub struct WidgetScreen {
    screen: Mutex<Option<Screen>>,
    /// Done was pressed: the next client tick closes the screen (the input hooks' host only
    /// reads).
    close: AtomicBool,
}

impl WidgetScreen {
    /// Runs `input` on the open screen's widgets and acts on their answer. `Flow::Cancel` when a
    /// widget took the input, so the game does nothing more with it.
    fn input(&self, host: &dyn ClientHost, input: impl FnOnce(&mut Widgets) -> Outcome) -> Flow {
        if host.mod_screen() != Some(ID) {
            return Flow::Continue;
        }
        let mut screen = self.screen.lock().unwrap();
        let Some(screen) = screen.as_mut() else {
            return Flow::Continue;
        };
        let outcome = input(&mut screen.widgets);
        match outcome {
            Outcome::Pressed(id) if id == screen.copy => {
                let text = screen
                    .widgets
                    .text_field(screen.from)
                    .map(|f| f.value().to_owned());
                if let (Some(text), Some(to)) = (text, screen.widgets.text_field_mut(screen.to)) {
                    to.set_value(&text);
                }
            }
            Outcome::Pressed(id) if id == screen.done => self.close.store(true, Ordering::Relaxed),
            Outcome::Changed(id) if id == screen.slider => {
                let slider = screen.widgets.slider_mut(id).unwrap();
                slider.label = Text::literal(format!("Preview: {:.0}%", slider.value() * 100.0));
            }
            Outcome::Settled(id) if id == screen.slider => {
                screen.releases += 1;
                let value = screen.widgets.slider(id).unwrap().value() * 100.0;
                screen.widgets.label_mut(screen.last_release).unwrap().text =
                    Text::literal(format!("Release {}: {value:.0}%", screen.releases));
            }
            _ => {}
        }
        if outcome.handled() {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for WidgetScreen {
    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.f8" && host.playing() {
            *self.screen.lock().unwrap() = None;
            host.mod_screen_open(ID);
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        if self.close.swap(false, Ordering::Relaxed) {
            host.mod_screen_close(ID);
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(ID) {
            return;
        }
        let [width, _] = event.draw.size();
        let mut screen = self.screen.lock().unwrap();
        let screen = screen.get_or_insert_with(|| Screen::new(width));
        screen.resize(width);
        event
            .draw
            .draw_menu_background([0.0, 30.0, width, 200.0], true);
        // A refused label is not drawn; screen input remains usable.
        let _ = screen
            .widgets
            .draw(&mut *event.draw, host, event.screen.mouse);
    }

    fn screen_controls(&self, host: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
        if host.mod_screen() == Some(ID) {
            for control in event.controls {
                if matches!(control.kind, ScreenControlKind::Slider { .. }) {
                    let mut style = ControlPresentation::new(control.id);
                    style.outline = Some(0xff00_ff00);
                    event.presentation.push(style);
                }
            }
        }
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        self.input(host, |w| w.mouse_scrolled(event.screen.mouse, event.scroll))
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        let (at, button, modifiers) = (event.screen.mouse, event.button, event.modifiers);
        self.input(host, |w| w.mouse_pressed(host, at, button, modifiers))
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        let button = event.button;
        self.input(host, |w| w.mouse_released(button))
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        let (at, button) = (event.screen.mouse, event.button);
        self.input(host, |w| w.mouse_dragged(host, at, button))
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        let (key, modifiers) = (event.key, event.modifiers);
        self.input(host, |w| w.key_pressed(host, key, modifiers))
    }

    fn screen_char_typed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        let c = event.c;
        self.input(host, |w| w.char_typed(host, c))
    }
}
// ANCHOR_END: widget_screen
