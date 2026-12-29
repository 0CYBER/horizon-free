//! Inventory animation hooks on real Game frames and the software Vulkan HUD painter.
use super::{BookType, Game, HudBatch, ItemStack, Overlay, Screen};
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{command::args::GameMode, gfx::entity_pixel_test::render_hud};
use mod_api::{
    ClientHost, Flow, GuiLayerPostEvent, GuiLayerPreEvent, Hooks, ItemDecorationsEvent, ItemPart,
    ModEntry, RecipeBookRenderEvent, Registrar, RegistrationContext,
    ScreenRecipeBookButtonPreEvent, ScreenRenderPreEvent,
};
use mod_platform::testing::with_mods;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const SIZE: [u32; 2] = [321, 240];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const CYAN: [u8; 4] = [0, 255, 255, 255];
const MAGENTA: [u8; 4] = [255, 0, 255, 255];
const HOTBAR: &str = "minecraft:hotbar";

fn render(game: &Game<'_>, batch: &HudBatch, size: [u32; 2]) -> Vec<u8> {
    render_hud(batch, &game.gui.atlas, size).expect("software Vulkan inventory draw")
}

/// Whether the crafting book's entry can be crafted from what the menu holds now.
fn craftable(game: &mut Game<'_>, entry_index: usize) -> bool {
    let available = game.pad_recipe_stock();
    game.recipe_ui.book.as_ref().is_some_and(|book| {
        book.entries
            .get(entry_index)
            .is_some_and(|entry| book.can_craft(entry, &available))
    })
}

fn frame(game: &mut Game<'_>, size: [u32; 2]) -> Vec<u8> {
    let batch = game.hud_layers(size);
    render(game, &batch, size)
}

fn pixel(pixels: &[u8], size: [u32; 2], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * size[0] + x) * 4) as usize;
    pixels[at..at + 4].try_into().unwrap()
}

#[derive(Default)]
struct BookProbe {
    paint: AtomicBool,
    cancel: AtomicBool,
    seen: Mutex<Vec<([f32; 4], bool)>>,
}

struct BookPainter(Arc<BookProbe>);

#[mod_api::__subscriptions]
impl Hooks for BookPainter {
    fn screen_render_pre(&self, _: &dyn ClientHost, _: &mut ScreenRenderPreEvent<'_>) -> Flow {
        if self.0.cancel.load(Ordering::Relaxed) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn recipe_book_render(&self, _: &dyn ClientHost, event: &mut RecipeBookRenderEvent<'_>) {
        self.0
            .seen
            .lock()
            .unwrap()
            .push((event.rect, event.covers_menu));
        assert_eq!(event.draw.hotbar_origin(), None);
        if self.0.paint.load(Ordering::Relaxed) {
            let [w, h] = event.draw.size();
            let [x, y, _, _] = event.rect;
            event.draw.fill([0.0, 0.0, w, h], 0xFFFF00FF);
            event.draw.fill([x + 8.0, y + 8.0, 4.0, 4.0], 0xFF00FF00);
        }
    }
}

#[test]
#[ignore = "daily"]
fn inventory_animation_draw_book_and_controls() {
    let probe = Arc::new(BookProbe::default());
    let mods = vec![ModEntry::new(
        "recipe-panel",
        Box::new(BookPainter(probe.clone())),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Inventory;
            game.container = None;
            game.craft_size = 2;
            game.settings.gui_scale = 1;
            game.level.recipe_book.open = [false; 4];
            game.level.recipe_book.filtering = [false; 4];
            game.ui.hide_gui = true;
            game.inventory.fill(None);
            game.recipe_ui.test_viewport = Some(SIZE);
            let batch = HudBatch::scratch(SIZE);
            let book = BookType::Crafting;
            let seen = || std::mem::take(&mut *probe.seen.lock().unwrap());
            game.hud_layers(SIZE);
            assert!(seen().is_empty(), "a closed book does not fire");

            // The book button still opens it, and page arrows and the filter still own input.
            let [bx, by, ..] = game.book_button_rect(book, &batch);
            game.cursor = (bx + 2.0, by + 2.0).into();
            assert!(game.recipe_book_click(false));
            let [x, y, w, h] = game.recipe_book_rect(&batch).unwrap();
            game.level.recipe_book.recipes.extend(
                game.recipe_ui
                    .book
                    .as_ref()
                    .unwrap()
                    .entries
                    .iter()
                    .map(|entry| entry.id.clone()),
            );
            game.cursor = (2.0, 2.0).into();
            let vanilla = frame(game, SIZE);
            assert_eq!(seen(), [([x, y, w, h], true)]);
            assert!(
                game.recipe_ui.view.buttons.len() > 20,
                "prepared recipes occupy several pages"
            );
            game.cursor = (x + 94.0, y + 138.0).into();
            assert!(game.recipe_book_click(false));
            assert_eq!(game.recipe_ui.page, 1);

            probe.paint.store(true, Ordering::Relaxed);
            game.cursor = (2.0, 2.0).into();
            let painted = frame(game, SIZE);
            assert_eq!(seen(), [([x, y, w, h], true)]);
            let (mx, my) = (x as u32 + 9, y as u32 + 9);
            assert_ne!(pixel(&vanilla, SIZE, mx, my), GREEN);
            assert_eq!(pixel(&painted, SIZE, mx, my), GREEN);
            assert_eq!(pixel(&painted, SIZE, mx + 6, my), MAGENTA);

            game.cursor = (x + 111.0, y + 13.0).into();
            let hovered = frame(game, SIZE);
            assert_eq!(seen(), [([x, y, w, h], true)]);
            assert_ne!(
                hovered, painted,
                "the deferred filter tooltip draws above recipe_book_render"
            );
            assert!(game.recipe_book_click(false));
            assert!(game.book_filtering(book));
            assert_eq!(game.recipe_ui.page, 0);

            let wide = [500, SIZE[1]];
            game.cursor = (2.0, 2.0).into();
            let wide_rect = game.recipe_book_rect(&HudBatch::scratch(wide)).unwrap();
            game.hud_layers(wide);
            assert_eq!(seen(), [(wide_rect, false)]);

            probe.cancel.store(true, Ordering::Relaxed);
            game.hud_layers(SIZE);
            assert!(
                seen().is_empty(),
                "Screen Render.Pre suppresses the book stage too"
            );
            assert!(game.book_open(book), "the underlying open flag stays set");
        });
    });
}

#[derive(Default)]
struct ButtonProbe {
    cancel: AtomicBool,
    seen: Mutex<Vec<(Option<String>, [f32; 4])>>,
}

struct ButtonPainter(Arc<ButtonProbe>);

#[mod_api::__subscriptions]
impl Hooks for ButtonPainter {
    fn screen_recipe_book_button_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut ScreenRecipeBookButtonPreEvent<'_>,
    ) -> Flow {
        assert_eq!(event.screen.id, "inventory");
        self.0
            .seen
            .lock()
            .unwrap()
            .push((event.screen.menu.map(str::to_owned), event.rect));
        event.draw.fill(event.rect, 0xFFFF00FF);
        if self.0.cancel.load(Ordering::Relaxed) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

#[test]
#[ignore = "daily"]
fn recipe_book_button_pre_replaces_only_the_stock_toggle_sprite() {
    use crate::game::remote::tests::{connect_menu_test, spawn_menu_test};
    use horizon_protocol::packets::play::{self, Clientbound as C};

    let button = Arc::new(ButtonProbe::default());
    let panel = Arc::new(BookProbe::default());
    let mods = vec![
        ModEntry::new("book-toggle", Box::new(ButtonPainter(button.clone()))),
        ModEntry::new("book-panel", Box::new(BookPainter(panel.clone()))),
    ]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            let _server = connect_menu_test(game);
            spawn_menu_test(game);
            game.handle_packet(C::PlayerPosition(play::PlayerPosition {
                teleport: 1,
                position: [8.5, 65.0, 8.5],
                delta: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                relatives: 0,
            }))
            .unwrap();
            game.remote.as_mut().unwrap().level_load.finish();
            let size = [500, 240];
            game.title = None;
            game.settings.gui_scale = 1;
            game.recipe_ui.test_viewport = Some(size);
            game.ui.hide_gui = true;
            game.level.recipe_book.open = [false; 4];
            game.set_screen(Screen::Inventory);
            game.cursor = (276.0, 107.0).into();
            let seen = || std::mem::take(&mut *button.seen.lock().unwrap());
            let closed = [266.0, 98.0, 20.0, 18.0];

            // Continuing paints the hovered sprite over our fill. Cancelling leaves the fill.
            let stock = frame(game, size);
            assert_eq!(seen(), [(None, closed)]);
            assert_ne!(pixel(&stock, size, 276, 107), MAGENTA);
            button.cancel.store(true, Ordering::Relaxed);
            let replaced = frame(game, size);
            assert_eq!(seen(), [(None, closed)]);
            assert_eq!(pixel(&replaced, size, 276, 107), MAGENTA);
            assert!(panel.seen.lock().unwrap().is_empty());

            // The replacement still opens and closes the book, moving with the inventory.
            assert!(game.recipe_book_click(false));
            game.hud_layers(size);
            assert_eq!(seen(), [(None, [343.0, 98.0, 20.0, 18.0])]);
            assert_eq!(panel.seen.lock().unwrap().len(), 1);
            game.cursor = (353.0, 107.0).into();
            assert!(game.recipe_book_click(false));
            assert!(!game.book_open(BookType::Crafting));

            panel.cancel.store(true, Ordering::Relaxed);
            game.hud_layers(size);
            assert!(seen().is_empty(), "a cancelled screen has no toggle draw");
            panel.cancel.store(false, Ordering::Relaxed);

            let builtin = game.remote.as_ref().unwrap().builtin.clone();
            let menus = builtin.get("minecraft:menu").unwrap();
            for (name, x) in [
                ("minecraft:crafting", Some(167.0)),
                ("minecraft:furnace", Some(182.0)),
                ("minecraft:blast_furnace", Some(182.0)),
                ("minecraft:smoker", Some(182.0)),
                ("minecraft:generic_9x3", None),
            ] {
                game.handle_packet(C::OpenScreen(play::OpenScreen {
                    container: 7,
                    menu: menus.id(name).unwrap(),
                    title: horizon_core::nbt::Tag::String(name.into()),
                }))
                .unwrap();
                game.hud_layers(size);
                if let Some(x) = x {
                    assert_eq!(seen(), [(Some(name.to_owned()), [x, 71.0, 20.0, 18.0])]);
                } else {
                    assert!(seen().is_empty(), "a chest has no book");
                }
            }
        });
    });
}

#[derive(Default)]
struct HotbarProbe {
    paint: AtomicBool,
    cancel: AtomicBool,
    items: Mutex<Vec<(Option<[f32; 2]>, f32)>>,
    posts: Mutex<Vec<Option<[f32; 2]>>>,
}

#[derive(Clone)]
struct Decorator(Arc<HotbarProbe>);

#[mod_api::horizon_part]
impl ItemPart for Decorator {
    fn item_decorations(&self, _: &dyn ClientHost, event: &mut ItemDecorationsEvent<'_>) {
        let draw = &mut *event.draw;
        let origin = draw.hotbar_origin();
        self.0
            .items
            .lock()
            .unwrap()
            .push((origin, draw.game_time_delta_ticks()));
        if origin.is_none() || !self.0.paint.load(Ordering::Relaxed) {
            return;
        }
        assert_eq!(draw.translation(), [0.0; 2]);
        assert!(!draw.pop_translation());
        assert!(draw.push_translation());
        assert!(draw.translate([40.0, 50.0]));
        draw.push_clip([8.0, 20.0, 14.0, 16.0]).unwrap();
        assert!(draw.push_translation());
        assert!(draw.translate([2.0, 0.0]));
        assert!(draw.item(event.stack.item(), [8.0, 20.0], 16.0));
        assert!(draw.pop_translation());
        assert_eq!(draw.translation(), [40.0, 50.0]);
        draw.gui_draw_item_decorations_with(event.stack, [8.0, 20.0], Some("7"));
        draw.pop_clip().unwrap();
        draw.gui_draw_item_decorations_with(event.stack, [32.0, 20.0], Some("7"));
        // Leave a shifted clip and a pushed translation open: neither affects later hook calls.
        draw.push_clip([0.0, 0.0, 1.0, 1.0]).unwrap();
    }
}

struct HudPainter(Arc<HotbarProbe>);

#[mod_api::__subscriptions]
impl Hooks for HudPainter {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.item_key("minecraft:diamond");
        r.item_part(key, Decorator(self.0.clone()));
    }

    fn gui_layer_pre(&self, _: &dyn ClientHost, event: &mut GuiLayerPreEvent<'_>) -> Flow {
        assert_eq!(event.draw.hotbar_origin(), None);
        if event.layer == HOTBAR && self.0.cancel.load(Ordering::Relaxed) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn gui_layer_post(&self, _: &dyn ClientHost, event: &mut GuiLayerPostEvent<'_>) {
        let origin = event.draw.hotbar_origin();
        if event.layer != HOTBAR {
            assert_eq!(origin, None);
            return;
        }
        self.0.posts.lock().unwrap().push(origin);
        assert_eq!(event.draw.translation(), [0.0; 2]);
        if let Some([x, y]) = origin
            && self.0.paint.load(Ordering::Relaxed)
        {
            event.draw.fill([x + 80.0, y + 8.0, 2.0, 2.0], 0xFF00FFFF);
            event.draw.fill([12.0, 12.0, 2.0, 2.0], 0xFF00FF00);
        }
    }
}

#[test]
#[ignore = "daily"]
fn inventory_animation_draw_hotbar_and_translated_items() {
    crate::game::in_own_process(
        "game::recipe_book::animation_draw_tests::inventory_animation_draw_hotbar_and_translated_items",
        || {
            let probe = Arc::new(HotbarProbe::default());
            let mods: mod_api::Mods = vec![ModEntry::new(
                "hotbar-paint",
                Box::new(HudPainter(probe.clone())),
            )]
            .into();
            with_mods(mods.clone(), || {
                crate::game::api_values::install_parts(&mods).unwrap();
                with_client_game(|game| {
                    game.title = None;
                    game.screen = Screen::Playing;
                    game.mode = GameMode::Survival;
                    game.settings.gui_scale = 1;
                    game.ui.hide_gui = false;
                    game.inventory.fill(None);
                    let stack = ItemStack::new("minecraft:diamond", 5);
                    game.inventory[0] = Some(stack.clone());
                    game.selected = 0;
                    game.clock.reset();
                    assert_eq!(game.clock.advance(Duration::from_millis(125), 100.0), 1);
                    game.frame_ticks = 2.5;
                    let items = || std::mem::take(&mut *probe.items.lock().unwrap());
                    let posts = || std::mem::take(&mut *probe.posts.lock().unwrap());
                    let origin = Some([69.0, 218.0]);
                    let normal = frame(game, SIZE);
                    assert_eq!(items(), [(origin, 1.25)]);
                    assert_eq!(posts(), [origin]);

                    probe.paint.store(true, Ordering::Relaxed);
                    let painted = frame(game, SIZE);
                    assert_eq!(
                        items(),
                        [(origin, 1.25)],
                        "decoration-only does not re-enter the hook"
                    );
                    assert_eq!(posts(), [origin]);
                    assert_ne!(
                        pixel(&normal, SIZE, 149, 226),
                        BLACK,
                        "marker is on the stock panel"
                    );
                    assert_eq!(pixel(&painted, SIZE, 149, 226), CYAN);
                    assert_eq!(pixel(&painted, SIZE, 12, 12), GREEN);
                    assert_eq!(
                        pixel(&painted, SIZE, 80, 229),
                        pixel(&normal, SIZE, 80, 229)
                    );

                    let mut reference = HudBatch::scratch(SIZE);
                    game.draw_item_model(&mut reference, &stack, 50.0, 70.0);
                    game.paint_item_decorations(
                        &mut reference,
                        &stack,
                        48.0,
                        70.0,
                        Some("7".into()),
                    );
                    reference.clip_since(0, 48.0, 70.0, 62.0, 86.0);
                    game.paint_item_decorations(
                        &mut reference,
                        &stack,
                        72.0,
                        70.0,
                        Some("7".into()),
                    );
                    let reference = render(game, &reference, SIZE);
                    let mut count_pixels = 0;
                    for y in 70..86 {
                        for x in 48..89 {
                            let expected = pixel(&reference, SIZE, x, y);
                            assert_eq!(pixel(&painted, SIZE, x, y), expected, "pixel {x}, {y}");
                            if x >= 72 && expected != BLACK {
                                assert!(y >= 79, "the decoration-only pass never draws the icon");
                                count_pixels += 1;
                            }
                        }
                    }
                    assert!(count_pixels > 0, "the count text reached the actual batch");
                    assert_eq!(
                        pixel(&painted, SIZE, 30, 28),
                        BLACK,
                        "no draw at the untranslated slot"
                    );

                    probe.cancel.store(true, Ordering::Relaxed);
                    game.hud_layers(SIZE);
                    assert_eq!(posts(), [None]);
                    assert!(items().is_empty());
                    probe.cancel.store(false, Ordering::Relaxed);

                    game.mode = GameMode::Spectator;
                    game.hud_layers(SIZE);
                    assert_eq!(posts(), [None]);
                    assert!(items().is_empty());

                    game.mode = GameMode::Survival;
                    game.ui.hide_gui = true;
                    game.screen = Screen::Inventory;
                    game.container = None;
                    game.level.recipe_book.open = [false; 4];
                    game.hud_layers(SIZE);
                    assert!(posts().is_empty());
                    assert_eq!(
                        items(),
                        [(None, 1.25)],
                        "container slots do not inherit the HUD origin"
                    );
                });
            });
        },
    );
}

/// `RecipeBookComponent.time += a` with `a` the frame's
/// `getGameTimeDeltaTicks` (125 ms at a 100 ms tick target is 1.25), not
/// the window frame's wall-clock ticks.
#[test]
#[ignore = "daily"]
fn recipe_book_time_advances_by_the_clocks_delta_ticks() {
    with_client_game(|game| {
        game.title = None;
        game.screen = Screen::Inventory;
        game.container = None;
        game.craft_size = 2;
        game.settings.gui_scale = 1;
        game.level.recipe_book.open = [false; 4];
        game.level.recipe_book.filtering = [false; 4];
        game.ui.hide_gui = true;
        game.inventory.fill(None);
        game.recipe_ui.test_viewport = Some(SIZE);
        let batch = HudBatch::scratch(SIZE);
        let book = BookType::Crafting;
        game.hud_layers(SIZE);
        let [bx, by, ..] = game.book_button_rect(book, &batch);
        game.cursor = (bx + 2.0, by + 2.0).into();
        assert!(game.recipe_book_click(false));
        assert!(game.book_open(book));
        game.recipe_ui.time = 0.0;
        game.clock.reset();
        assert_eq!(game.clock.advance(Duration::from_millis(125), 100.0), 1);
        game.frame_ticks = 99.0;
        game.hud_layers(SIZE);
        assert_eq!(game.recipe_ui.time, 1.25);
    });
}

/// `RecipeBookComponent.tryPlaceRecipe`: clicking the recipe placed last
/// again is refused once it can no longer be crafted — nothing is placed,
/// the book stays open and the click is not claimed — while another
/// uncraftable recipe still places (here, as a ghost).
#[test]
#[ignore = "daily"]
fn repeat_click_on_the_last_placed_recipe_is_refused_once_it_cannot_be_crafted() {
    with_client_game(|game| {
        game.title = None;
        game.screen = Screen::Inventory;
        game.container = None;
        game.craft_size = 2;
        game.settings.gui_scale = 1;
        game.level.recipe_book.open = [false; 4];
        game.level.recipe_book.filtering = [false; 4];
        game.ui.hide_gui = true;
        game.inventory.fill(None);
        game.inventory[0] = Some(ItemStack::new("minecraft:oak_planks", 4));
        game.level
            .recipe_book
            .recipes
            .insert("minecraft:crafting_table".to_owned());
        game.level
            .recipe_book
            .recipes
            .insert("minecraft:stick".to_owned());
        game.level.recipe_book.open[BookType::Crafting.index()] = true;
        let size = [500, 240];
        game.recipe_ui.test_viewport = Some(size);
        let batch = HudBatch::scratch(size);
        let book_type = BookType::Crafting;
        game.refresh_book_view(book_type);
        let target = game
            .recipe_ui
            .book
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|e| e.id == "minecraft:crafting_table")
            .expect("the book lists the crafting table");
        let click_button_of = |game: &Game<'_>, entry: usize| {
            let (n, at) = game
                .recipe_ui
                .view
                .buttons
                .iter()
                .enumerate()
                .find_map(|(n, b)| {
                    b.entries
                        .iter()
                        .position(|&(i, _)| i == entry)
                        .map(|at| (n, at))
                })
                .expect("the entry has a button");
            (n, at)
        };
        let (xo, yo) = game.book_origin(&batch);
        let (n, at) = click_button_of(game, target);
        let (x, y) = Game::button_pos(xo, yo, n);
        game.recipe_ui.time = at as f32 * 30.0;
        game.cursor = (x + 2.0, y + 2.0).into();
        assert!(game.recipe_book_click(false), "the first click places");
        assert!(
            (100..104).all(|s| game.slot_mut(s).is_some()),
            "the recipe's ingredients fill the grid"
        );

        // The ingredients go away without a crafting-slot click (thrown,
        // moved into a chest…): the recipe placed last cannot be crafted.
        game.inventory.fill(None);
        for s in 100..104 {
            *game.slot_mut(s) = None;
        }
        assert!(!craftable(game, target));
        assert!(
            !game.recipe_book_click(false),
            "the repeat click is refused and not claimed"
        );
        assert!(game.book_open(book_type), "the book stays open");
        assert!(
            (100..104).all(|s| game.slot_mut(s).is_none()),
            "nothing is placed again"
        );
        assert!(game.recipe_ui.ghost.is_empty(), "no ghost recipe either");

        // A different recipe the player cannot craft is not refused: it
        // places, and locally that shows as a ghost recipe.
        let stick = game
            .recipe_ui
            .book
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|e| e.id == "minecraft:stick")
            .expect("the book lists the stick");
        let (xo, yo) = game.book_origin(&batch);
        let (n, at) = click_button_of(game, stick);
        let (x, y) = Game::button_pos(xo, yo, n);
        game.recipe_ui.time = at as f32 * 30.0;
        game.cursor = (x + 2.0, y + 2.0).into();
        assert!(game.recipe_book_click(false), "the other recipe places");
        assert!(
            !game.recipe_ui.ghost.is_empty(),
            "the uncraftable other recipe ghosts into the grid"
        );
    });
}

/// The press that reaches the book first (`inventory_press`) must not offer
/// the same press to the book again through its container fallback: a refused
/// overlay click on the last placed recipe consumes the overlay, so a second
/// dispatch would place the recipe on the button underneath instead.
#[test]
#[ignore = "daily"]
fn refused_overlay_click_is_not_redispatched_to_the_button_underneath() {
    with_client_game(|game| {
        game.title = None;
        game.screen = Screen::Inventory;
        game.container = None;
        game.craft_size = 2;
        game.settings.gui_scale = 1;
        game.level.recipe_book.open = [false; 4];
        game.level.recipe_book.filtering = [false; 4];
        game.ui.hide_gui = true;
        game.inventory.fill(None);
        game.inventory[0] = Some(ItemStack::new("minecraft:oak_planks", 4));
        game.level
            .recipe_book
            .recipes
            .insert("minecraft:crafting_table".to_owned());
        game.level
            .recipe_book
            .recipes
            .insert("minecraft:stick".to_owned());
        game.level.recipe_book.open[BookType::Crafting.index()] = true;
        let size = [500, 240];
        game.recipe_ui.test_viewport = Some(size);
        let batch = HudBatch::scratch(size);
        let book_type = BookType::Crafting;
        game.refresh_book_view(book_type);
        let entry_of = |game: &Game<'_>, id: &str| {
            game.recipe_ui
                .book
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .position(|e| e.id == id)
                .unwrap_or_else(|| panic!("the book lists {id}"))
        };
        let button_of = |game: &Game<'_>, entry: usize| {
            let (n, at) = game
                .recipe_ui
                .view
                .buttons
                .iter()
                .enumerate()
                .find_map(|(n, b)| {
                    b.entries
                        .iter()
                        .position(|&(i, _)| i == entry)
                        .map(|at| (n, at))
                })
                .expect("the entry has a button");
            (n, at)
        };
        // Place the crafting table recipe once, then take its ingredients
        // away from elsewhere: it is the last placed and no longer craftable.
        let placed = entry_of(game, "minecraft:crafting_table");
        let (xo, yo) = game.book_origin(&batch);
        let (n, at) = button_of(game, placed);
        let (x, y) = Game::button_pos(xo, yo, n);
        game.recipe_ui.time = at as f32 * 30.0;
        game.cursor = (x + 2.0, y + 2.0).into();
        assert!(game.recipe_book_click(false), "the first click places");
        game.inventory.fill(None);
        for s in 100..104 {
            *game.slot_mut(s) = None;
        }
        assert!(!craftable(game, placed));
        // An alternatives overlay of the placed recipe sits over the stick
        // button: its first cell is the refused repeat click, and the stick
        // button underneath is what a second dispatch would place.
        let stick = entry_of(game, "minecraft:stick");
        let (xo, yo) = game.book_origin(&batch);
        let (bn, _) = button_of(game, stick);
        let (bx, by) = Game::button_pos(xo, yo, bn);
        game.recipe_ui.overlay = Some(Overlay {
            x: bx - 4.0,
            y: by - 5.0,
            entries: vec![(placed, false), (stick, false)],
        });
        game.recipe_ui.time = 0.0;
        game.cursor = (bx + 2.0, by + 2.0).into();
        game.inventory_press(false);
        assert!(game.book_open(book_type), "the book stays open");
        assert!(
            (100..104).all(|s| game.slot_mut(s).is_none()),
            "nothing is placed by the refused click"
        );
        assert!(
            game.recipe_ui.ghost.is_empty(),
            "the button underneath must not place its recipe on the same press"
        );
    });
}

/// A server's furnace menu has a furnace book: `remote_open_screen_body`
/// gives it a furnace container, so `active_book` is the furnace book while
/// `remote` is set. The book must count the furnace input (slot 300), not a
/// crafting grid the server never sent, or a craftable smelting recipe looks
/// uncraftable and the repeat-click guard refuses it.
#[test]
#[ignore = "daily"]
fn remote_furnace_book_counts_the_furnace_input() {
    use horizon_client::containers::{BlockEntity, Furnace, FurnaceKind};
    with_client_game(|game| {
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "RecipeFurnace").unwrap();
        game.screen = Screen::Inventory;
        game.station = None;
        game.craft_size = 2;
        game.remote
            .as_mut()
            .unwrap()
            .menu
            .set(Some((7, "minecraft:furnace".into())));
        let pos = (0, 64, 0);
        game.world.block_entities.insert(
            pos,
            BlockEntity::Furnace(Furnace {
                kind: FurnaceKind::Furnace,
                items: [None, None, None],
                lit_remaining: 0,
                lit_total: 0,
                cooking_timer: 0,
                cooking_total: 0,
                speed: 1.0,
                recipes_used: std::collections::HashMap::new(),
            }),
        );
        game.container = Some(pos);
        assert_eq!(game.active_book(), Some(BookType::Furnace));
        game.inventory.fill(None);
        *game.slot_mut(300) = Some(ItemStack::new("minecraft:cobblestone", 1));
        assert!(
            game.book_available(BookType::Furnace)
                .keys()
                .iter()
                .any(|key| &**key == "minecraft:cobblestone"),
            "the furnace input is counted"
        );
        *game.slot_mut(300) = None;
        assert!(
            !game
                .book_available(BookType::Furnace)
                .keys()
                .iter()
                .any(|key| &**key == "minecraft:cobblestone"),
            "an empty furnace input counts nothing"
        );
    });
}
