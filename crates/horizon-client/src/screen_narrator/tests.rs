use super::*;
use crate::widgets::Row;
use ElementType::*;

/// Keys and their arguments as they are, so the tests read what the
/// narration is made of without a language loaded.
fn keys(key: &str, args: &[&str]) -> String {
    if args.is_empty() {
        key.to_owned()
    } else {
        format!("{key}({})", args.join(", "))
    }
}

const GUI: (f32, f32) = (427.0, 240.0);

struct Harness {
    n: ScreenNarrator,
    cursor: (f32, f32),
    pad_focus: Option<[f32; 4]>,
    gui: (f32, f32),
}

impl Harness {
    fn new() -> Self {
        let mut n = ScreenNarrator {
            clock: Some(0),
            ..Default::default()
        };
        n.turned_on(0);
        Self {
            n,
            cursor: (-1.0, -1.0),
            pad_focus: None,
            gui: GUI,
        }
    }
    /// A frame of `screen` drawn and read at `at`.
    fn draw(&mut self, at: i64, screen: &ScreenInfo, items: &[Narratable]) -> Vec<String> {
        self.draw_with(at, screen, items, None)
    }
    fn draw_with(
        &mut self,
        at: i64,
        screen: &ScreenInfo,
        items: &[Narratable],
        tooltip: Option<&str>,
    ) -> Vec<String> {
        self.n.clock = Some(at);
        self.n.generation += 1;
        self.n.frame = Narration {
            screen: Some(screen.clone()),
            items: items.to_vec(),
            tooltip: tooltip.map(str::to_owned),
        };
        self.n
            .step(at, self.gui, self.cursor, self.pad_focus, false, &keys)
    }
    fn at(&mut self, at: i64) -> &mut ScreenNarrator {
        self.n.clock = Some(at);
        &mut self.n
    }
    /// A left click where the mouse is.
    fn press(&mut self, at: i64) {
        self.n.clock = Some(at);
        self.n.mouse_pressed(self.cursor, true);
    }
}

fn button(message: &str, y: f32) -> Narratable {
    Narratable::button(message, [100.0, y, 200.0, 20.0], true)
}

fn title_screen() -> (ScreenInfo, Vec<Narratable>) {
    (
        ScreenInfo::new("title", "Title Screen"),
        vec![
            button("Singleplayer", 100.0),
            button("Multiplayer", 124.0),
            Narratable::button("Minecraft Realms", [100.0, 148.0, 200.0, 20.0], false),
            button("Options...", 196.0),
        ],
    )
}

#[test]
fn a_screen_opening_says_its_title_and_how_to_navigate() {
    let mut h = Harness::new();
    let (screen, items) = title_screen();
    // Under the mouse already, but `init` narrates before the render.
    h.cursor = (150.0, 110.0);
    assert_eq!(
        h.draw(0, &screen, &items),
        ["Title Screen. narrator.screen.usage"]
    );
    // The same screen drawn again says nothing new.
    assert!(h.draw(16, &screen, &items).is_empty());
    assert!(h.draw(5000, &screen, &items).is_empty());
}

#[test]
fn hovering_a_button_names_it_once_the_suppression_ends() {
    let mut h = Harness::new();
    let (screen, items) = title_screen();
    h.draw(0, &screen, &items);
    h.cursor = (150.0, 130.0);
    h.at(100).mouse_moved();
    // Due at 850, but quiet for 2 s after init.
    assert!(h.draw(1000, &screen, &items).is_empty());
    // Realms is inactive: three narratables, Multiplayer the second.
    assert_eq!(
        h.draw(2001, &screen, &items),
        [
            "gui.narrate.button(Multiplayer). narrator.position.screen(2, 3). \
                 narration.button.usage.hovered"
        ]
    );
    // Moving to Options... says only what changed.
    h.cursor = (150.0, 200.0);
    h.at(3000).mouse_moved();
    assert!(h.draw(3700, &screen, &items).is_empty());
    assert_eq!(
        h.draw(3751, &screen, &items),
        ["gui.narrate.button(Options...). narrator.position.screen(3, 3)"]
    );
}

#[test]
fn a_click_focuses_its_widget_and_the_focus_is_narrated_first() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("options", "Options");
    let items = [button("FOV: 70", 50.0), button("Done", 200.0)];
    h.draw(0, &screen, &items);
    h.cursor = (150.0, 60.0);
    h.press(10);
    // A click lifts the suppression: 200 ms later, focused.
    assert_eq!(
        h.draw(211, &screen, &items),
        [
            "gui.narrate.button(FOV: 70). narrator.position.screen(1, 2). \
                 narration.component_list.usage. narration.button.usage.focused"
        ]
    );
    // The focused one was narrated last: the hovered one goes first.
    h.cursor = (150.0, 205.0);
    h.at(300).mouse_moved();
    assert_eq!(
        h.draw(1051, &screen, &items),
        ["gui.narrate.button(Done). narrator.position.screen(2, 2). \
                 narration.button.usage.hovered"]
    );
    // A click on nothing keeps the focus; a new screen drops it.
    h.at(1100).mouse_pressed((0.0, 0.0), true);
    assert_eq!(h.n.click_focus, Some(items[0].identity()));
    h.draw(1200, &ScreenInfo::new("video", "Video Settings"), &items);
    assert_eq!(h.n.click_focus, None);
}

#[test]
fn inactive_widgets_are_not_narrated_and_a_single_one_has_no_position() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("death", "You Died!");
    let inactive = [
        Narratable::button("Respawn", [100.0, 100.0, 200.0, 20.0], false),
        Narratable::button("Title Screen", [100.0, 124.0, 200.0, 20.0], false),
    ];
    assert_eq!(
        h.draw(0, &screen, &inactive),
        ["You Died!. narrator.screen.usage"]
    );
    h.cursor = (150.0, 110.0);
    let items = [
        Narratable::button("Respawn", [100.0, 100.0, 200.0, 20.0], true),
        Narratable::button("Title Screen", [100.0, 124.0, 200.0, 20.0], false),
    ];
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items),
        ["gui.narrate.button(Respawn). narration.button.usage.hovered"]
    );
}

#[test]
fn sliders_cycle_buttons_and_checkboxes_say_how_to_use_them() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("video", "Video Settings");
    let items = [
        Narratable::slider("FOV: 70", [0.0, 0.0, 150.0, 20.0], true),
        Narratable::new(
            What::Cycle {
                message: "Graphics: Fancy".into(),
                next: "Fabulous!".into(),
                active: true,
            },
            [0.0, 30.0, 150.0, 20.0],
        ),
        Narratable::new(
            What::Checkbox {
                message: "Do not show this screen again".into(),
                selected: true,
                active: true,
            },
            [0.0, 60.0, 150.0, 20.0],
        ),
    ];
    h.draw(0, &screen, &items);
    // The controller's ring focuses the slider, as the arrows would:
    // the keyboard can't change it before Enter.
    h.pad_focus = Some(items[0].rect);
    h.at(3000).set_input(InputType::KeyboardArrow);
    h.n.keyboard_action();
    assert_eq!(
        h.draw(3201, &screen, &items),
        [
            "gui.narrate.slider(FOV: 70). narrator.position.screen(1, 3). \
                 narration.component_list.usage. \
                 narration.slider.usage.focused.keyboard_cannot_change_value"
        ]
    );
    h.pad_focus = None;
    h.cursor = (10.0, 40.0);
    h.at(4000).mouse_moved();
    assert_eq!(
        h.draw(4751, &screen, &items),
        [
            "gui.narrate.button(Graphics: Fancy). narrator.position.screen(2, 3). \
                 narration.cycle_button.usage.hovered(Fabulous!)"
        ]
    );
    h.cursor = (10.0, 70.0);
    h.at(5000).set_input(InputType::Mouse);
    h.n.mouse_pressed(h.cursor, true);
    assert_eq!(
        h.draw(5201, &screen, &items),
        ["gui.narrate.button(Do not show this screen again). \
                 narrator.position.screen(3, 3). narration.component_list.usage. \
                 narration.checkbox.usage.focused.uncheck"]
    );
    // A click focuses a slider that the keys can then change.
    h.cursor = (10.0, 10.0);
    h.press(6000);
    assert_eq!(
        h.draw(6201, &screen, &items),
        [
            "gui.narrate.slider(FOV: 70). narrator.position.screen(1, 3). \
                 narration.slider.usage.focused"
        ]
    );
}

#[test]
fn a_hovered_widget_reads_its_tooltip_as_a_hint() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("options", "Options");
    let items = [
        button("Language...", 50.0),
        button("Done", 200.0).hint("Back to the game"),
    ];
    h.draw(0, &screen, &items);
    h.cursor = (150.0, 60.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw_with(
            3751,
            &screen,
            &items,
            Some("Translations may not be accurate")
        ),
        [
            "gui.narrate.button(Language...). narrator.position.screen(1, 2). \
                 Translations may not be accurate. narration.button.usage.hovered"
        ]
    );
    // Its own hint, whatever the frame's tooltip.
    h.cursor = (150.0, 205.0);
    h.at(4000).mouse_moved();
    assert_eq!(
        h.draw_with(4751, &screen, &items, Some("Other")),
        ["gui.narrate.button(Done). narrator.position.screen(2, 2). Back to the game"]
    );
}

#[test]
fn an_object_list_narrates_its_hovered_row_or_its_selection() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("select_world", "Select World");
    let list = |hovered: Option<Row>| {
        Narratable::new(
            What::List {
                kind: ListKind::Object,
                total: 3,
                hovered,
                selected: Some(Row::new(0, "Selected: World A")),
            },
            [0.0, 50.0, 427.0, 150.0],
        )
        .key(widgets::key_of(&"worlds"))
    };
    let items = vec![
        list(Some(Row::new(1, "Selected: World B"))),
        button("Play Selected World", 210.0),
    ];
    h.draw(0, &screen, &items);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items),
        ["Selected: World B. narrator.position.screen(1, 2). \
                 narrator.position.list(2, 3)"]
    );
    // Clicked: focused, its selection and how to move it.
    h.cursor = (10.0, 60.0);
    h.press(4000);
    let items = vec![list(None), button("Play Selected World", 210.0)];
    assert_eq!(
        h.draw(4201, &screen, &items),
        ["Selected: World A. narrator.position.list(1, 3). \
                 narration.component_list.usage. narration.selection.usage"]
    );
}

#[test]
fn tabs_name_the_hovered_or_current_tab() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("create_world", "Create New World");
    let mut current = Row::new(0, "Game");
    current.hint = Some(String::new());
    let tabs = Narratable::new(
        What::List {
            kind: ListKind::Tabs,
            total: 3,
            hovered: None,
            selected: Some(current),
        },
        [0.0, 0.0, 427.0, 24.0],
    )
    .focused(true);
    // Focused at init (a keyboard user's initial focus).
    assert_eq!(
        h.draw(0, &screen, &[tabs]),
        [
            "Create New World. gui.narrate.tab(Game). narrator.position.tab(1, 3). . \
                 narration.tab_navigation.usage"
        ]
    );
}

/// `GroupNarration.grid(4, ..)`: the cell under the mouse is said with its
/// column and row among as many columns as there are cells to fill.
#[test]
fn a_grid_narrates_the_cells_column_and_row() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("container", "Stonecutter");
    let list = widgets::key_of(&"recipes");
    let items = |count: usize, hovered: usize| {
        let mut items =
            vec![Narratable::grid(4, count, Some(hovered), [52.0, 15.0, 64.0, 54.0]).key(list)];
        items.extend((0..count).map(|i| {
            let (x, y) = (52.0 + (i % 4) as f32 * 16.0, 15.0 + (i / 4) as f32 * 18.0);
            Narratable::named(format!("Recipe {i}"), [x, y, 16.0, 18.0], true)
                .key(widgets::key_of(&i))
                .without_tooltip()
                .child_of(list, i)
        }));
        items
    };
    h.draw(0, &screen, &items(10, 6));
    h.cursor = (90.0, 40.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items(10, 6)),
        ["Recipe 6. narrator.position.grid(3, 4, 2, 3). narration.button.usage.hovered"]
    );
    h.cursor = (70.0, 20.0);
    h.at(6000).mouse_moved();
    let said = h.draw(6751, &screen, &items(2, 1)).concat();
    assert!(
        said.contains("narrator.position.grid(2, 2, 1, 1)"),
        "{said}"
    );
}

#[test]
fn a_container_list_narrates_its_row_and_the_rows_widget() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("options/Video", "Video Settings");
    let list = widgets::key_of(&"options");
    let child = |message: &str, x: f32, y: f32, row: usize| {
        Narratable::button(message, [x, y, 150.0, 20.0], true)
            .key(widgets::key_of(&message))
            .child_of(list, row)
    };
    let items = vec![
        Narratable::new(
            What::ContainerList {
                rows: 3,
                hovered_row: Some(1),
                columns: None,
            },
            [0.0, 30.0, 427.0, 150.0],
        )
        .key(list),
        child("Graphics: Fancy", 50.0, 40.0, 0),
        child("Render Distance: 12", 210.0, 40.0, 0),
        child("Max Framerate: 120", 50.0, 64.0, 1),
        child("VSync: ON", 210.0, 64.0, 1),
        button("Done", 200.0),
    ];
    h.draw(0, &screen, &items);
    h.cursor = (250.0, 70.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items),
        [
            "gui.narrate.button(VSync: ON). narrator.position.screen(1, 2). \
                 narrator.position.list(2, 3). narrator.position.object_list(2, 2). \
                 narration.button.usage.hovered"
        ]
    );
    // A click on a row's widget focuses it, and the list with it: the
    // keyboard's narration reads the focused row.
    h.press(4000);
    assert_eq!(h.n.click_focus, Some(widgets::key_of(&"VSync: ON")));
    h.at(4100).keyboard_action();
    assert_eq!(
        h.draw(4301, &screen, &items),
        ["narration.component_list.usage. narration.button.usage.focused"]
    );
}

#[test]
fn a_screen_of_its_own_elements_skips_the_widgets() {
    let mut h = Harness::new();
    let chat = ScreenInfo::new("chat", "Chat screen")
        .without_widgets()
        .without_navigation()
        .element(Usage, 0, "Input message and press Enter to send")
        .element(Title, 1, "Message to send: hi");
    let items = [Narratable::edit_box("", "hi", [2.0, 228.0, 423.0, 12.0]).focused(true)];
    assert_eq!(
        h.draw(0, &chat, &items),
        ["Chat screen. Message to send: hi. Input message and press Enter to send"]
    );
    // NO_TITLE still says its empty title.
    let connecting = ScreenInfo::new("connect", "");
    assert_eq!(h.draw(10, &connecting, &[]), [". narrator.screen.usage"]);
}

#[test]
fn a_repeating_screen_says_what_changed_every_two_seconds() {
    let mut h = Harness::new();
    let loading = |p: u32| {
        ScreenInfo::new("level_loading", "")
            .without_navigation()
            .element(Title, 0, format!("Loading {p}%"))
            .repeat_every(2000)
    };
    assert_eq!(h.draw(0, &loading(0), &[]), ["Loading 0%"]);
    assert!(h.draw(1500, &loading(40), &[]).is_empty());
    assert_eq!(h.draw(2001, &loading(50), &[]), ["Loading 50%"]);
    assert!(h.draw(4002, &loading(50), &[]).is_empty());
    // `triggerImmediateNarration(true)` at once.
    h.n.frame.screen = Some(loading(60));
    assert_eq!(
        h.n.step(4100, GUI, (0.0, 0.0), None, true, &keys),
        ["Loading 60%"]
    );
}

#[test]
fn a_resize_narrates_the_screen_again() {
    let mut h = Harness::new();
    let (screen, items) = title_screen();
    h.draw(0, &screen, &items);
    h.gui = (640.0, 360.0);
    assert_eq!(
        h.draw(5000, &screen, &items),
        ["Title Screen. narrator.screen.usage"]
    );
    // And is quiet for two seconds again.
    h.cursor = (150.0, 110.0);
    h.at(5100).mouse_moved();
    assert!(h.draw(6000, &screen, &items).is_empty());
}

#[test]
fn a_keyboard_user_hears_nothing_more_until_the_next_key() {
    let mut h = Harness::new();
    let (screen, items) = title_screen();
    h.draw(0, &screen, &items);
    h.at(10).set_input(InputType::KeyboardTab);
    h.n.keyboard_action();
    // Options opened from the title screen by keyboard.
    let options = ScreenInfo::new("options", "Options");
    assert_eq!(
        h.draw(100, &options, &items),
        ["Options. narrator.screen.usage"]
    );
    h.cursor = (150.0, 110.0);
    h.at(200).mouse_moved();
    assert!(h.draw(100_000, &options, &items).is_empty());
    h.at(100_001).keyboard_action();
    assert_eq!(
        h.draw(100_202, &options, &items),
        [
            "gui.narrate.button(Singleplayer). narrator.position.screen(1, 3). \
                 narration.button.usage.hovered"
        ]
    );
    // A screen opened from the game forgets the keyboard.
    h.n.frame.screen = None;
    h.n.step(100_300, GUI, h.cursor, None, false, &keys);
    assert_eq!(
        h.draw(100_400, &options, &items),
        ["Options. narrator.screen.usage"]
    );
    assert_eq!(h.n.input, InputType::None);
}

#[test]
fn the_narrator_turned_on_over_a_screen_narrates_it_two_seconds_later() {
    let mut h = Harness::new();
    let (screen, items) = title_screen();
    // Ctrl+B before the frames record: the screen open is taken as it
    // is, silently, then narrated 2 s after the key.
    h.n.recording = false;
    h.at(1000).status_changed(true, Trigger::Keyboard);
    h.n.turned_on(h.n.generation);
    h.cursor = (150.0, 110.0);
    assert!(h.draw(1016, &screen, &items).is_empty());
    assert!(h.draw(3000, &screen, &items).is_empty());
    // Only what changed since: the hovered button, which init didn't see.
    assert_eq!(
        h.draw(3001, &screen, &items),
        [
            "gui.narrate.button(Singleplayer). narrator.position.screen(1, 3). \
                 narration.button.usage.hovered"
        ]
    );
}

#[test]
fn key_binds_rows_name_their_key_and_headers_their_category() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("options/KeyBinds", "Key Binds");
    let list = widgets::key_of(&"options/KeyBinds/list");
    let child = |n: Narratable, row: usize, x: f32| {
        n.key(widgets::key_of(&(list, row, x as i32)))
            .child_of(list, row)
    };
    let items = vec![
        Narratable::container_list(3, Some(1), [0.0, 38.0, 427.0, 160.0]).key(list),
        child(
            Narratable::text("Movement", [180.0, 40.0, 60.0, 17.0]),
            0,
            180.0,
        ),
        child(
            Narratable::named(
                "Jump is bound to gui.narrate.button(Space)",
                [200.0, 60.0, 75.0, 20.0],
                true,
            ),
            1,
            200.0,
        ),
        child(
            Narratable::named("Reset Jump button", [280.0, 60.0, 50.0, 20.0], false),
            1,
            280.0,
        ),
        button("Done", 210.0),
    ];
    h.draw(0, &screen, &items);
    h.cursor = (210.0, 65.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items),
        [
            "Jump is bound to gui.narrate.button(Space). narrator.position.screen(1, 2). \
                 narrator.position.list(2, 3). narrator.position.object_list(1, 2). \
                 narration.button.usage.hovered"
        ]
    );
    // The category header row narrates its text, nothing more.
    let mut items = items;
    items[0] = Narratable::container_list(3, Some(0), [0.0, 38.0, 427.0, 160.0]).key(list);
    h.cursor = (200.0, 45.0);
    h.at(4000).mouse_moved();
    assert_eq!(
        h.draw(4751, &screen, &items),
        ["Movement. narrator.position.list(1, 3)"]
    );
}

#[test]
fn a_switch_narrates_its_own_message_and_next_value() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("create_world", "Create New World");
    let items = [Narratable::new(
        What::NamedCycle {
            title: "Generate Structures. gui.narrate.button(: ON). Villages".into(),
            next: "OFF".into(),
            active: true,
        },
        [100.0, 100.0, 44.0, 20.0],
    )
    .hint("Villages")];
    h.draw(0, &screen, &items);
    h.cursor = (110.0, 110.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &items),
        [
            "Generate Structures. gui.narrate.button(: ON). Villages. Villages. \
                 narration.cycle_button.usage.hovered(OFF)"
        ]
    );
}

/// `RecipeBookToggleButton.updateWidgetNarration`.
#[test]
fn a_panels_button_narrates_whether_it_is_open_and_what_a_press_does() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("container", "Crafting");
    let button = |open| {
        [Narratable::toggle(
            "Recipe Book",
            [100.0, 100.0, 20.0, 18.0],
            open,
        )]
    };
    h.draw(0, &screen, &button(false));
    h.cursor = (110.0, 110.0);
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw(3751, &screen, &button(false)),
        [
            "gui.narrate.button(Recipe Book). narration.button.state.closed. narration.button.usage.hovered.open"
        ]
    );
    h.at(5000).mouse_moved();
    assert_eq!(
        h.draw(5751, &screen, &button(true)),
        [
            "gui.narrate.button(Recipe Book). narration.button.state.open. narration.button.usage.hovered.close"
        ]
    );
}

#[test]
fn the_recipe_books_widgets_are_narrated_among_the_screens() {
    let mut h = Harness::new();
    let screen = ScreenInfo::new("container", "Crafting");
    let book = widgets::key_of(&"recipe_book");
    let in_book = |n: Narratable, i: usize| n.key(widgets::key_of(&(book, i))).in_group(book);
    let items = |visible: bool, search_focused: bool| {
        vec![
            Narratable::button("", [10.0, 100.0, 20.0, 18.0], true),
            Narratable::group(visible, [40.0, 40.0, 147.0, 166.0]).key(book),
            in_book(
                Narratable::recipe("Oak Planks", false, [51.0, 71.0, 25.0, 25.0]),
                0,
            ),
            in_book(
                Narratable::recipe("Torch", true, [76.0, 71.0, 25.0, 25.0]).recipe_grid(2, 1),
                1,
            ),
            in_book(
                Narratable::edit_box("Search Items", "to", [65.0, 53.0, 81.0, 14.0])
                    .focused(search_focused),
                2,
            ),
            in_book(
                Narratable::cycle(
                    ": Showing All",
                    ": Showing Craftable",
                    [150.0, 52.0, 26.0, 16.0],
                    true,
                )
                .hint("Showing All"),
                3,
            ),
            in_book(Narratable::button("", [10.0, 43.0, 35.0, 27.0], true), 4),
        ]
    };
    // Visible, it says nothing of its own.
    h.cursor = (80.0, 80.0);
    assert_eq!(
        h.draw(0, &screen, &items(true, false)),
        ["Crafting. narrator.screen.usage"]
    );
    // A hovered recipe: its place on the screen, result and usage, no tooltip.
    h.at(3000).mouse_moved();
    assert_eq!(
        h.draw_with(3751, &screen, &items(true, false), Some("Torch")),
        [
            "narration.recipe(Torch). narrator.position.screen(3, 6). narration.recipe.grid_position(2, 1). narration.button.usage.hovered. narration.recipe.usage.more"
        ]
    );
    // The filter reads its tooltip.
    h.cursor = (160.0, 60.0);
    h.at(4000).mouse_moved();
    assert_eq!(
        h.draw(4751, &screen, &items(true, false)),
        [
            "gui.narrate.button(: Showing All). narrator.position.screen(5, 6). Showing All. narration.cycle_button.usage.hovered(: Showing Craftable)"
        ]
    );
    // The focused search box wins over what the mouse is on.
    h.at(5000).mouse_moved();
    assert_eq!(
        h.draw(5751, &screen, &items(true, true)),
        [
            "gui.narrate.editBox(Search Items, to). narrator.position.screen(4, 6). narration.component_list.usage"
        ]
    );
    // The toggle button before it wins among the hovered.
    h.cursor = (15.0, 105.0);
    h.at(6000).mouse_moved();
    assert_eq!(
        h.draw(6751, &screen, &items(true, false)),
        ["gui.narrate.button(). narrator.position.screen(1, 6). narration.button.usage.hovered"]
    );
    // Hidden: neither narrated nor counted.
    h.cursor = (80.0, 80.0);
    h.at(7000).mouse_moved();
    let hidden = &items(false, false)[..2];
    assert_eq!(h.draw(7751, &screen, hidden), ["narrator.screen.usage"]);
    assert_eq!(
        h.draw(8000, &ScreenInfo::new("container/2", "Crafting"), hidden),
        ["Crafting. narrator.screen.usage"]
    );
}

#[test]
fn the_drawers_hear_which_widget_has_the_focus() {
    let mut n = ScreenNarrator {
        clock: Some(0),
        ..Default::default()
    };
    let rect = [100.0, 40.0, 150.0, 20.0];
    let tick = |n: &mut ScreenNarrator, frame: u64, at: i64| {
        widgets::begin_screen(|| ScreenInfo::new("options/Video", "Video"));
        widgets::narratable(|| Narratable::button("VSync: ON", rect, true));
        widgets::end_frame(frame);
        n.clock = Some(at);
        n.frame_with(true, GUI, (0.0, 0.0), None, &keys)
    };
    tick(&mut n, 50_000, 0);
    tick(&mut n, 50_001, 16);
    assert!(!widgets::narration_focused(rect));
    n.clock = Some(100);
    n.mouse_pressed((110.0, 50.0), true);
    tick(&mut n, 50_002, 116);
    assert!(widgets::narration_focused(rect));
}

#[test]
fn turning_the_narrator_on_with_its_button_says_what_the_click_changed() {
    // The narrator can speak but is off: the screens' narration runs
    // all the same (`shouldRunNarration` is `isActive`).
    let mut n = ScreenNarrator {
        clock: Some(0),
        ..Default::default()
    };
    let mut frames = 40_000;
    let mut tick = |n: &mut ScreenNarrator, at: i64, label: &str, next: &str, cursor| {
        widgets::begin_screen(|| ScreenInfo::new("options/Accessibility", "Accessibility"));
        let (label, next) = (label.to_owned(), next.to_owned());
        widgets::narratable(|| Narratable::cycle(label, next, [100.0, 40.0, 150.0, 20.0], true));
        widgets::narratable(|| button("Done", 200.0));
        frames += 1;
        widgets::end_frame(frames);
        n.clock = Some(at);
        n.frame_with(true, GUI, cursor, None, &keys)
    };
    let over = (150.0, 50.0);
    // The first turn switches the frames' recording on.
    assert!(tick(&mut n, 0, "Narrator: OFF", "Narrates All", over).is_empty());
    assert!(widgets::narrating());
    // Built and said (saySystemNow drops it while the status is off).
    assert_eq!(
        tick(&mut n, 16, "Narrator: OFF", "Narrates All", over),
        ["Accessibility. narrator.screen.usage"]
    );
    n.clock = Some(100);
    n.mouse_moved();
    assert_eq!(
        tick(&mut n, 2017, "Narrator: OFF", "Narrates All", over),
        [
            "gui.narrate.button(Narrator: OFF). narrator.position.screen(1, 2). \
                 narration.cycle_button.usage.hovered(Narrates All)"
        ]
    );
    // The click turns it on (announced at once by the status update);
    // 200 ms later the screen says only what the click changed.
    n.clock = Some(3000);
    n.mouse_pressed(over, true);
    assert!(
        tick(
            &mut n,
            3016,
            "Narrator: Narrates All",
            "Narrates Chat",
            over
        )
        .is_empty()
    );
    assert_eq!(
        tick(
            &mut n,
            3201,
            "Narrator: Narrates All",
            "Narrates Chat",
            over
        ),
        [
            "gui.narrate.button(Narrator: Narrates All). narration.component_list.usage. \
                 narration.cycle_button.usage.focused(Narrates Chat)"
        ]
    );
    // Without speech nothing is recorded or built.
    assert!(n.frame_with(false, GUI, over, None, &keys).is_empty());
    assert!(!widgets::narrating());
}

#[test]
fn the_game_translates_with_the_current_language() {
    let mut h = Harness::new();
    h.n.clock = Some(0);
    h.n.generation += 1;
    h.n.frame = Narration {
        screen: Some(ScreenInfo::new("pause", "Game Menu")),
        items: Vec::new(),
        tooltip: None,
    };
    assert_eq!(
        h.n.step(0, GUI, (0.0, 0.0), None, false, &translate),
        [format!(
            "Game Menu. {}",
            translate("narrator.screen.usage", &[])
        )]
    );
    assert_eq!(
        translate("gui.narrate.button", &["Done"]),
        crate::lang::tr("gui.narrate.button", &[&"Done"])
    );
}
