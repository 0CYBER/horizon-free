//! Books (`BookEditScreen`, `BookSignScreen`, `BookViewScreen`,
//! `LecternScreen`): writing pages of a book and quill (14 lines of 114
//! pixels, 1024 characters, 100 pages), signing it into a written book,
//! reading written books, and lecterns (placing a book, turning its pages
//! with a redstone pulse, the comparator output and taking the book).
use super::key_focus::editor_typing_allowed;
use super::{
    Game,
    api_values::TryIntoApi,
    chat::PLAYER_NAME,
    commands::{Target, execute::Source},
    screen_info,
};
use horizon_client::{
    block_entity_item,
    containers::{BlockEntity, Lectern},
    first_person::Hand,
    hud::{HudBatch, rgba},
    item_data::{StackData, WrittenBook},
    items::ItemStack,
    menu::{Kind, Menu},
    mobs::Who,
    text::Text,
    ui,
    widgets::{self, Narratable, ScreenInfo},
};
use horizon_core::nbt::Tag;
use horizon_core::position::BlockPos;
use horizon_protocol::packets::play::{self, Clientbound as C, Serverbound as S};
use horizon_world::{level::flags as level_flags, registry::BlockStateId};
use mod_api::client::widgets::byte_index;
use winit::keyboard::KeyCode;

const BLACK: u32 = 0xFF00_0000;
const PAGE_CHARS: usize = 1024;
const MAX_PAGES: usize = 100;
const LINES: usize = 14;

fn book_title_box() -> ui::EditBox {
    let mut edit = ui::EditBox::new(0.0, 0.0, 114.0, 9.0);
    edit.bordered = false;
    edit.max_length = 15;
    edit.text_color = BLACK;
    // BookSignScreen sets the title box centred.
    edit.centered = true;
    edit.focused = true;
    edit
}
fn book_page_box() -> ui::EditBox {
    let mut edit = ui::EditBox::new(0.0, 0.0, 114.0, 9.0);
    edit.bordered = false;
    edit.multiline = true;
    edit.max_length = PAGE_CHARS;
    edit.text_color = BLACK;
    edit.focused = true;
    edit
}

/// Where a book's text is, from its top left corner, above its page buttons.
const BOOK_TEXT: [f32; 4] = [36.0, 16.0, 120.0, 136.0];

/// The page and its footer buttons, not the full-screen shade behind them.
pub(super) fn book_rect(width: f32) -> [f32; 4] {
    [width / 2.0 - 100.0, 2.0, 200.0, 214.0]
}

pub(super) enum BookScreen {
    Edit {
        /// Inventory slot of the book (the selected hotbar slot).
        slot: usize,
        pages: Vec<String>,
        page: usize,
        signing: bool,
        title: String,
        /// BookSignScreen's title box (`EditBox` of 15).
        title_edit: ui::EditBox,
        /// BookEditScreen's page (`MultiLineEditBox`).
        page_edit: ui::EditBox,
    },
    View {
        pages: Vec<Text>,
        page: usize,
        lectern: Option<(i32, i32, i32)>,
    },
}
impl BookScreen {
    fn begin_signing(&mut self) {
        if let Self::Edit {
            signing,
            title,
            title_edit,
            ..
        } = self
        {
            *signing = true;
            title_edit.set_value(title.as_str());
            title_edit.reset_blink();
        }
    }

    /// The screen-opening lifecycle's id (lecterns have their own legacy id).
    pub(super) fn id(&self) -> &'static str {
        match self {
            Self::Edit { signing: true, .. } => "book_sign",
            Self::Edit { .. } => "book_edit",
            Self::View {
                lectern: Some(_), ..
            } => "lectern",
            Self::View { .. } => "book_view",
        }
    }

    pub(super) fn editor_id(&self) -> &'static str {
        match self {
            Self::View { .. } => "book_view",
            _ => self.id(),
        }
    }
}
/// The pages a book screen reads: a written book's components (so their
/// click events stay), else a writable book's text.
fn view_pages(data: Option<&StackData>) -> Vec<Text> {
    let Some(data) = data else { return Vec::new() };
    let Some(w) = &data.written else {
        return data.writable_pages.iter().map(Text::untrusted).collect();
    };
    let tagged = w.page_tags.len() == w.pages.len();
    w.pages
        .iter()
        .enumerate()
        .map(|(i, page)| match tagged.then(|| &w.page_tags[i]) {
            // A component object, or a component list (`ComponentSerialization`
            // takes both; servers behind ViaVersion send the list form).
            Some(tag @ (horizon_core::nbt::Tag::Compound(_) | horizon_core::nbt::Tag::List(_))) => {
                horizon_client::entity_nbt::name_text(tag)
            }
            _ => Text::untrusted(page),
        })
        .collect()
}
impl Game<'_> {
    pub(super) fn book_overlay_view(&self) -> Option<mod_api::EditorOverlayView> {
        use mod_api::EditorOverlayView;
        Some(match self.book.as_ref()? {
            BookScreen::View {
                pages,
                page,
                lectern,
            } => EditorOverlayView::BookView {
                page: *page,
                page_count: pages.len().max(1),
                text: pages.get(*page).map(|text| {
                    text.try_into_api()
                        .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
                }),
                lectern: lectern.map(|(x, y, z)| mod_api::BlockPos::new(x, y, z)),
                can_take: lectern.is_some() && self.may_build(),
            },
            BookScreen::Edit {
                signing: true,
                title_edit,
                ..
            } => EditorOverlayView::BookSign {
                title: title_edit.value.clone(),
                author: self.book_sign_author().to_owned(),
                selection: [title_edit.cursor, title_edit.highlight],
            },
            BookScreen::Edit {
                pages,
                page,
                page_edit,
                ..
            } => EditorOverlayView::BookEdit {
                page: *page,
                page_count: pages.len(),
                text: pages[*page].clone(),
                selection: [page_edit.cursor, page_edit.highlight],
            },
        })
    }

    fn book_sign_author(&self) -> &str {
        self.remote
            .as_ref()
            .map_or(PLAYER_NAME, |r| r.profile_name.as_str())
    }

    fn book_lines(&self, page: &str) -> Vec<Text> {
        self.page_lines(&Text::untrusted(page))
    }
    fn page_lines(&self, page: &Text) -> Vec<Text> {
        self.gui.atlas.font.split(page, 114.0)
    }
    /// `BookViewScreen.mouseClicked`: the click event of the text under the
    /// cursor on the page.
    fn book_link_at(&self, page: &Text, left: f32) -> Option<horizon_client::text::ClickEvent> {
        self.book_style_at(page, left)?.click
    }
    /// `ActiveTextCollector` over the page: the style of the character
    /// under the cursor, for its click and hover events.
    fn book_style_at(&self, page: &Text, left: f32) -> Option<horizon_client::text::Style> {
        let (mx, my) = self.cursor.input();
        let row = ((my - 32.0) / 9.0).floor();
        if row < 0.0 || row >= LINES as f32 {
            return None;
        }
        let lines = self.page_lines(page);
        let line = lines.get(row as usize)?.resolve_legacy();
        let mut x = mx - (left + 36.0);
        if x < 0.0 {
            return None;
        }
        for (c, style) in line.chars() {
            x -= self.gui.atlas.font.advance(c, style);
            if x < 0.0 {
                return Some(style.clone());
            }
        }
        None
    }
    /// `BookViewScreen.handleClickEvent`: a page link turns to its page
    /// (`forcePage`), a web link goes through the confirm-link flow.
    fn book_follow_link(
        &mut self,
        link: horizon_client::text::ClickEvent,
        count: usize,
        lectern: Option<(i32, i32, i32)>,
    ) {
        use horizon_client::text::ClickEvent;
        match link {
            ClickEvent::ChangePage(target) => {
                let target = (target - 1).clamp(0, count.saturating_sub(1) as i32);
                let Some(BookScreen::View { page, .. }) = self.book.as_mut() else {
                    return;
                };
                if let Some(key) = lectern {
                    // LecternScreen.forcePage: the menu's button 100 + page.
                    if target != *page as i32 {
                        self.lectern_button(key, 100 + target);
                    }
                } else if target != *page as i32 {
                    *page = target as usize;
                }
            }
            ClickEvent::OpenUrl(url) => self.click_url(url),
            // closeContainerOnServer, then clickCommandAction with no screen
            // after the command: the book closes and the command runs. A
            // lectern's screen goes with its menu; a book is still the screen
            // a confirmation returns to.
            ClickEvent::RunCommand(command) => {
                let book = if lectern.is_none() {
                    self.book.take()
                } else {
                    None
                };
                self.close_book();
                self.click_command(&command);
                if let Some(book) = book {
                    self.command_prompt_returns_to(super::remote_chat::Behind::Book(Box::new(
                        book,
                    )));
                }
            }
            // Screen.defaultHandleClickEvent: copied, the book stays open.
            ClickEvent::CopyToClipboard(value) => {
                use horizon_client::clipboard::Clipboard;
                self.clipboard.set(&value);
            }
            // defaultHandleGameClickEvent: the dialog opens over the book.
            ClickEvent::ShowDialog(dialog) => self.show_dialog_ref(&dialog),
            // Screen.defaultHandleGameClickEvent: custom actions retain the book.
            ClickEvent::Custom { id, payload } => {
                if let Some(remote) = &self.remote {
                    remote
                        .session
                        .send_custom_click(&id, payload.map(std::sync::Arc::unwrap_or_clone));
                }
            }
            // SuggestCommand's insertText does nothing on a book; a server's
            // text never opens a file.
            ClickEvent::SuggestCommand(_) | ClickEvent::OpenFile(_) | ClickEvent::Profiler(_) => {}
        }
    }
    /// `WritableBookItem.use` / `WrittenBookItem.use` (`Player.openItemGui`).
    /// A server's player writes in its own client's editor
    /// (`LocalPlayer.openItemGui`), and reads on its own client once told to
    /// (`ServerPlayer.openItemGui`'s ClientboundOpenBookPacket).
    pub(super) fn use_book(&mut self, stack: &ItemStack) -> bool {
        let written = match &*stack.item {
            "minecraft:writable_book" => false,
            "minecraft:written_book" => true,
            _ => return false,
        };
        // `ServerPlayer.openItemGui` resolves a written book for the player
        // opening it before the screen reads it.
        let held;
        let stack = if written && self.resolve_held_book() {
            held = self.held().cloned();
            held.as_ref().unwrap_or(stack)
        } else {
            stack
        };
        if self.lan_acting.is_some() {
            if written && stack.data().is_some_and(|d| d.written.is_some()) {
                let hand = i32::from(self.hand == Hand::Off);
                self.guest_packets
                    .push(C::OpenBook(play::OpenBook { hand }));
            }
        } else if let Some(screen) = self.book_screen(stack) {
            self.open_book(screen);
        }
        // WritableBookItem.use / WrittenBookItem.use count every open.
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        true
    }
    /// `ServerPlayer.openItemGui` -> `WrittenBookContent.resolveForItem`: the
    /// selectors and scores of the written book in the acting hand become
    /// their text for the player opening it, and the book is marked resolved
    /// (so it is never resolved again). True when the pages were rewritten.
    fn resolve_held_book(&mut self) -> bool {
        let Some(mut book) = self
            .held()
            .and_then(|s| s.data())
            .and_then(|d| d.written.clone())
        else {
            return false;
        };
        if book.resolved {
            return false;
        }
        let changed = self.resolve_book_pages(&mut book);
        if let Some(stack) = self.held_mut() {
            stack.data_mut().written = Some(book);
        }
        // The guest turn restores this inventory to the hub, whose menu
        // synchronization sends the changed resolved stack back to the client.
        changed
    }
    /// `WrittenBookContent.resolve`: each page's selectors and scores become
    /// the text they name at the command source in place
    /// (`ComponentUtils.resolve`), recursing into `extra` and `with`. The book
    /// is marked resolved either way, so a page that cannot be resolved is not
    /// retried (a page over 32767 characters cancels the rewrite).
    fn resolve_book_pages(&mut self, book: &mut WrittenBook) -> bool {
        let string = |v: &Tag| match v {
            Tag::String(s) => Some(s.to_string_lossy()),
            _ => None,
        };
        book.resolve(|tag| {
            let Tag::Compound(c) = tag else { return None };
            if let Some(Tag::String(selector)) = c.get(&"selector".into()) {
                let selector = selector.to_string_lossy();
                return Some(self.resolve_selector_text(&selector));
            }
            let score = c.get(&"score".into())?;
            let name = score.get("name").and_then(string).unwrap_or_default();
            let objective = score.get("objective").and_then(string).unwrap_or_default();
            let name = if name == "*" {
                PLAYER_NAME
            } else {
                name.as_str()
            };
            Some(
                self.score
                    .board
                    .score(name, &objective)
                    .map_or_else(String::new, |s| s.value.to_string()),
            )
        })
    }
    /// `LecternBlockEntity.setBook` and `loadAdditional` -> `resolveBook`: the
    /// book put on a lectern is resolved once for the lectern's own
    /// `createCommandSourceStack` (the block's centre, its placer as the entity
    /// when a player put it there), so a page's `@p` or `@e[distance=..]` reads
    /// from the lectern and not from whoever later opens it. A book with no
    /// written pages, or an already resolved one, is left as it is.
    pub(super) fn resolve_lectern_book(
        &mut self,
        book: &mut ItemStack,
        at: [i32; 3],
        placer: Option<Target>,
    ) {
        let Some(mut written) = book.data().and_then(|d| d.written.clone()) else {
            return;
        };
        if written.resolved {
            return;
        }
        let source = Source {
            entity: placer,
            pos: [
                f64::from(at[0]) + 0.5,
                f64::from(at[1]) + 0.5,
                f64::from(at[2]) + 0.5,
            ],
            rot: [0.0, 0.0],
            eyes: false,
            silent: true,
            store: None,
            dimension: self.dim,
            origin_dimension: self.dim,
            origin_player: false,
            level: None,
            block: None,
            cart: None,
            block_name: None,
        };
        self.with_source(source, |g| g.resolve_book_pages(&mut written));
        book.data_mut().written = Some(written);
    }
    /// `LecternBlockEntity.loadAdditional` -> `resolveBook` for the lecterns a
    /// chunk just brought in. A chunk is decoded off the game thread, where a
    /// page's selector or score cannot be read, so its books resolve here as
    /// the chunk enters the level, with each lectern's own
    /// `createCommandSourceStack` position, before the tick goes on. A client
    /// mirroring a server keeps the server's resolved book: the server owns
    /// the block entity.
    pub(super) fn resolve_loaded_lecterns(&mut self) {
        if self.remote.is_some() {
            return;
        }
        let mut lecterns: Vec<[i32; 3]> = Vec::new();
        for &(x, z, _) in &self.world.loaded_chunks {
            let Some(saved) = self
                .world
                .chunks
                .get(&(x, z))
                .and_then(|chunk| chunk.saved.as_deref())
            else {
                continue;
            };
            for (at, tag) in &saved.block_entity_sources {
                if horizon_client::save::text(tag.get("id")).as_deref() == Some("minecraft:lectern")
                {
                    lecterns.push([at.0, at.1, at.2]);
                }
            }
        }
        for at in lecterns {
            let key = (at[0], at[1], at[2]);
            let mut book = match self.world.block_entities.get_mut(&key) {
                Some(BlockEntity::Lectern(l)) => match l.book.take() {
                    Some(book) => book,
                    None => continue,
                },
                _ => continue,
            };
            self.resolve_lectern_book(&mut book, at, None);
            if let Some(BlockEntity::Lectern(l)) = self.world.block_entities.get_mut(&key) {
                l.book = Some(book);
            }
        }
    }
    /// The screen a book in hand opens: `BookEditScreen` for a book and
    /// quill, `BookViewScreen` for a written book, each only with its content
    /// component: a written book has none by default.
    fn book_screen(&self, stack: &ItemStack) -> Option<BookScreen> {
        Some(match &*stack.item {
            "minecraft:writable_book" => {
                let data = stack.data();
                if data.is_some_and(|d| d.other("!minecraft:writable_book_content").is_some()) {
                    return None;
                }
                let mut pages = data.map(|d| d.writable_pages.clone()).unwrap_or_default();
                if pages.is_empty() {
                    pages.push(String::new());
                }
                let mut page_edit = book_page_box();
                page_edit.set_value(&pages[0]);
                BookScreen::Edit {
                    slot: self.held_slot(),
                    pages,
                    page: 0,
                    signing: false,
                    title: String::new(),
                    title_edit: book_title_box(),
                    page_edit,
                }
            }
            "minecraft:written_book" if stack.data()?.written.is_some() => BookScreen::View {
                pages: view_pages(stack.data()),
                page: 0,
                lectern: None,
            },
            _ => return None,
        })
    }
    /// `MultiPlayerGameMode.useItem`'s own use of a book and quill on a
    /// server's client: its editor opens here at once.
    pub(super) fn remote_use_book(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:writable_book" {
            return false;
        }
        if let Some(screen) = self.book_screen(stack) {
            self.open_book(screen);
        }
        true
    }
    /// `ClientPacketListener.handleOpenBook`: the written book in that hand.
    pub(super) fn remote_open_book(&mut self, hand: i32) {
        let hand = if hand == 1 { Hand::Off } else { Hand::Main };
        let screen = self.with_hand(hand, |g| {
            let stack = g.held().filter(|s| &*s.item == "minecraft:written_book")?;
            g.book_screen(&stack.clone())
        });
        if let Some(screen) = screen {
            self.open_book(screen);
        }
    }
    /// Opens `screen` (through `open_screen_overlay`: a mod may keep it shut).
    pub(super) fn open_book(&mut self, screen: BookScreen) {
        self.open_screen_overlay(screen.id(), |game| {
            game.book = Some(screen);
            game.keys.clear();
            game.right = false;
            game.capture(false);
        });
    }
    /// `BookEditScreen` to `BookSignScreen` and back, each a
    /// `Minecraft.setScreen` (through `open_screen_overlay`).
    fn set_book_signing(&mut self, on: bool) {
        let id = if on { "book_sign" } else { "book_edit" };
        self.open_screen_overlay(id, |game| {
            if let Some(book @ BookScreen::Edit { .. }) = game.book.as_mut() {
                if on {
                    book.begin_signing();
                } else if let BookScreen::Edit { signing, .. } = book {
                    *signing = false;
                }
            }
        });
    }
    pub(super) fn close_book(&mut self) {
        // A server's lectern: LecternScreen's menu closes (closeContainer).
        if matches!(
            self.book,
            Some(BookScreen::View {
                lectern: Some(_),
                ..
            })
        ) && self.remote.is_some()
        {
            self.remote_close_container();
        }
        self.book = None;
        if self.screen == super::Screen::Playing && !self.screen_over_playing() {
            // Back to no screen (`Gui.setScreen(null)`): resume with the grab.
            self.audio.resume();
        }
        self.capture(self.screen == super::Screen::Playing && !self.screen_over_playing());
    }
    /// `BookEditScreen.saveChanges` (Done) and `BookSignScreen.saveChanges`
    /// (Sign and Close): the book in hand updated here and, on a server's
    /// client, sent (ServerboundEditBookPacket). Only Done erases the trailing
    /// empty pages; the Sign button just opens the sign screen, which sends
    /// the editor's pages as they are.
    fn save_book(&mut self, sign: bool) {
        let Some(BookScreen::Edit {
            slot, pages, title, ..
        }) = self.book.take()
        else {
            return;
        };
        let mut pages = pages;
        if !sign {
            erase_empty_trailing_pages(&mut pages);
        }
        // BookSignScreen sends `getValue().trim()`: Java's trim, not Unicode's.
        let title = sign.then(|| horizon_core::java_character::trim(&title).to_owned());
        if self.remote.is_some() {
            self.send(S::EditBook(play::EditBook {
                slot: slot as i32,
                pages: pages.clone(),
                title: title.clone(),
            }));
        }
        self.write_book(slot, pages, title);
        self.audio.resume();
        self.capture(true);
    }
    /// The book and quill at `slot` takes the pages, or with a title becomes
    /// the written book its writer signed.
    fn write_book(&mut self, slot: usize, pages: Vec<String>, title: Option<String>) {
        let author = self
            .lan_acting_name
            .clone()
            .unwrap_or_else(|| super::chat::PLAYER_NAME.to_owned());
        let Some(stack) = self
            .stack_in_mut(slot)
            .as_mut()
            .filter(|s| &*s.item == "minecraft:writable_book")
        else {
            return;
        };
        if let Some(title) = title {
            // `signBook` transmutes the carried stack, so a renamed book and
            // quill stays renamed and keeps its other components.
            let mut written = stack.transmute("minecraft:written_book", stack.count);
            let data = written.data_mut();
            data.set_writable_pages(Vec::new());
            data.written = Some(WrittenBook {
                title,
                author,
                generation: 0,
                pages,
                page_tags: Vec::new(),
                title_filtered: None,
                pages_filtered: Vec::new(),
                // `signBook`'s `new WrittenBookContent(..., true)`: the pages
                // are literals, so the content is already resolved.
                resolved: true,
            });
            *stack = written;
        } else {
            stack
                .data_mut()
                .set_writable_pages(if pages.iter().all(String::is_empty) {
                    Vec::new()
                } else {
                    pages
                });
            stack.tidy();
        }
    }
    /// `ServerGamePacketListenerImpl.handleEditBook`: a guest's book in a
    /// hotbar slot or its off hand (`updateBookContents`, `signBook`).
    pub(super) fn lan_edit_book(&mut self, conn: u32, p: play::EditBook) {
        if !((0..9).contains(&p.slot) || p.slot == super::shield::OFFHAND_SLOT as i32) {
            return;
        }
        let menu_slot = if p.slot == super::shield::OFFHAND_SLOT as i32 {
            45
        } else {
            36 + p.slot as usize
        };
        let cancelled = self.as_guest(conn, |g| {
            let mut cancel = false;
            let writable = g
                .stack_in(p.slot as usize)
                .is_some_and(|stack| &*stack.item == "minecraft:writable_book");
            if writable
                && let (Some(player), Some(name)) = (g.lan_acting_uuid, g.lan_acting_name.clone())
            {
                g.native_player_edit_book(
                    player,
                    &name,
                    p.pages.len() as i32,
                    p.title.is_some(),
                    &mut cancel,
                );
                if !cancel {
                    g.native_player_edit_book_text(
                        player,
                        &name,
                        &p.pages,
                        p.title.as_deref(),
                        &mut cancel,
                    );
                }
            }
            if cancel {
                return true;
            }
            g.write_book(p.slot as usize, p.pages, p.title);
            false
        });
        // A cancelled edit leaves the client's own copy of the book: forget
        // what was sent so the next broadcast resends the server's stack.
        if cancelled == Some(true)
            && let Some(host) = self.lan.as_mut()
        {
            let _ = host
                .hub
                .guests
                .update_connection(conn, |g| g.menu_sent[menu_slot] = None);
        }
    }
    /// A key and the text it typed in the open book (the keyboard, or a
    /// controller's on-screen keyboard).
    pub(super) fn book_input(&mut self, key: Option<KeyCode>, text: Option<&str>) {
        let typing_allowed =
            editor_typing_allowed(self.pad.menu.keyboard, self.pad.menu.focus.map(|f| f.kind));
        if let Some(BookScreen::Edit {
            title_edit,
            page_edit,
            ..
        }) = self.book.as_mut()
        {
            title_edit.focused = typing_allowed;
            page_edit.focused = typing_allowed;
        }
        match self.book.as_mut() {
            Some(BookScreen::View { .. }) => match key {
                Some(KeyCode::Escape) => self.close_book(),
                Some(KeyCode::PageUp) => self.turn_page(false),
                Some(KeyCode::PageDown) => self.turn_page(true),
                _ => {}
            },
            Some(BookScreen::Edit { signing: true, .. }) => match key {
                // `BookSignScreen` overrides neither `onClose` nor
                // `shouldCloseOnEsc`: Escape is `Screen.onClose`, which closes
                // the whole book and saves nothing.
                Some(KeyCode::Escape) => self.close_book(),
                // `BookSignScreen` signs when typing is allowed and title is non-empty.
                Some(KeyCode::Enter | KeyCode::NumpadEnter) => {
                    let title_non_empty = self.book.as_ref().is_some_and(
                        |b| matches!(b, BookScreen::Edit { title, .. } if !title.is_empty()),
                    );
                    if typing_allowed && title_non_empty {
                        self.save_book(true);
                    }
                }
                Some(KeyCode::Backspace | KeyCode::Delete) if !typing_allowed => {}
                Some(key) if self.book_title_key(key) => {}
                _ => {
                    if typing_allowed && let Some(typed) = text {
                        self.book_title_insert(typed);
                    }
                }
            },
            Some(BookScreen::Edit { .. }) => match key {
                // `BookEditScreen` overrides neither `onClose` nor
                // `shouldCloseOnEsc` either: Escape is `Screen.onClose`, and
                // only Done calls `saveChanges`.
                Some(KeyCode::Escape) => self.close_book(),
                Some(KeyCode::PageUp) => self.turn_page(false),
                Some(KeyCode::PageDown) => self.turn_page(true),
                Some(KeyCode::ArrowUp) => self.book_move_line(-1),
                Some(KeyCode::ArrowDown) => self.book_move_line(1),
                // MultilineTextField.keyPressed: Home and End seek the caret's
                // line; with the quirk modifier they go to the page's start and end.
                Some(edge @ (KeyCode::Home | KeyCode::End))
                    if !self.has_control_down_with_quirk() =>
                {
                    self.book_line_edge(edge == KeyCode::End)
                }
                Some(KeyCode::Enter | KeyCode::NumpadEnter) if typing_allowed => {
                    self.page_insert("\n")
                }
                Some(KeyCode::Backspace | KeyCode::Delete) if !typing_allowed => {}
                Some(key) if self.book_page_key(key) => {}
                _ => {
                    if typing_allowed && let Some(typed) = text {
                        self.page_insert(typed);
                    }
                }
            },
            None => {}
        }
    }
    /// Typing for `horizon-ctl type` (`\n` is a line break).
    pub(super) fn book_type(&mut self, text: &str) {
        let text = text.replace("\\n", "\n");
        let typing_allowed =
            editor_typing_allowed(self.pad.menu.keyboard, self.pad.menu.focus.map(|f| f.kind));
        match self.book.as_mut() {
            Some(BookScreen::Edit { signing: true, .. }) => {
                if typing_allowed {
                    self.book_title_insert(&text);
                }
            }
            Some(BookScreen::Edit { .. }) if typing_allowed => {
                self.page_insert(&text);
            }
            _ => {}
        }
        // Sync narratable focused state: typing accepted when focus is not on a Button
        if let Some(BookScreen::Edit {
            title_edit,
            page_edit,
            ..
        }) = self.book.as_mut()
        {
            title_edit.focused = typing_allowed;
            page_edit.focused = typing_allowed;
        }
    }
    /// `BookSignScreen.keyPressed` on the title box.
    fn book_title_key(&mut self, key: KeyCode) -> bool {
        // `EditBox.keyPressed`: the word modifier is `hasControlDownWithQuirk`.
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        let Some(BookScreen::Edit {
            title, title_edit, ..
        }) = self.book.as_mut()
        else {
            return false;
        };
        if !title_edit.key(key, ctrl, shift) {
            return false;
        }
        title.clone_from(&title_edit.value);
        true
    }
    fn book_title_insert(&mut self, text: &str) {
        let Some(BookScreen::Edit {
            title, title_edit, ..
        }) = self.book.as_mut()
        else {
            return;
        };
        title_edit.insert_text(text);
        title.clone_from(&title_edit.value);
    }
    /// `BookEditScreen.keyPressed` on the page, apart from the line moves.
    fn book_page_key(&mut self, key: KeyCode) -> bool {
        // `MultilineTextField.keyPressed`: the word modifier is
        // `hasControlDownWithQuirk`.
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        let before = match self.book.as_ref() {
            Some(BookScreen::Edit { page_edit, .. }) => Some((
                page_edit.value.clone(),
                page_edit.cursor,
                page_edit.highlight,
            )),
            _ => return false,
        };
        let handled = if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            page_edit.key(key, ctrl, shift)
        } else {
            false
        };
        if handled {
            self.page_keep(before);
        }
        handled
    }
    /// One character at a time, so a page stops at the last character that fits.
    fn page_insert(&mut self, text: &str) {
        for c in text.chars() {
            self.page_change(|edit| edit.insert_text(&c.to_string()));
        }
    }
    /// Ctrl+A/C/V/X: the title box while signing, else the page.
    pub(in crate::game) fn book_shortcut(
        &mut self,
        shortcut: horizon_client::clipboard::EditShortcut,
    ) {
        // Cut and Paste change text: gated like typing. Copy and Select All stay.
        if matches!(
            shortcut,
            horizon_client::clipboard::EditShortcut::Cut
                | horizon_client::clipboard::EditShortcut::Paste
        ) && !editor_typing_allowed(self.pad.menu.keyboard, self.pad.menu.focus.map(|f| f.kind))
        {
            return;
        }
        let signing = matches!(self.book, Some(BookScreen::Edit { signing: true, .. }));
        if signing {
            if let Some(BookScreen::Edit {
                title, title_edit, ..
            }) = self.book.as_mut()
            {
                title_edit.shortcut(shortcut, &mut self.clipboard);
                title.clone_from(&title_edit.value);
            }
            return;
        }
        let before = match self.book.as_ref() {
            Some(BookScreen::Edit { page_edit, .. }) => Some((
                page_edit.value.clone(),
                page_edit.cursor,
                page_edit.highlight,
            )),
            _ => None,
        };
        if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            page_edit.shortcut(shortcut, &mut self.clipboard);
        }
        self.page_keep(before);
    }
    /// Edit the page box, then keep it only within 14 lines and 1024 characters.
    fn page_change(&mut self, f: impl FnOnce(&mut ui::EditBox)) -> bool {
        let before = match self.book.as_ref() {
            Some(BookScreen::Edit { page_edit, .. }) => Some((
                page_edit.value.clone(),
                page_edit.cursor,
                page_edit.highlight,
            )),
            _ => return false,
        };
        let ran = if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            f(page_edit);
            true
        } else {
            false
        };
        ran && self.page_keep(before)
    }
    /// Write the page, or put the previous text back when it no longer fits.
    fn page_keep(&mut self, before: Option<(String, usize, usize)>) -> bool {
        let next = match self.book.as_ref() {
            Some(BookScreen::Edit { page_edit, .. }) => page_edit.value.clone(),
            _ => return false,
        };
        let ok = next.chars().count() <= PAGE_CHARS && self.book_lines(&next).len() <= LINES;
        let Some(BookScreen::Edit {
            pages,
            page,
            page_edit,
            ..
        }) = self.book.as_mut()
        else {
            return false;
        };
        if ok {
            pages[*page].clone_from(&page_edit.value);
        } else if let Some((value, cursor, highlight)) = before {
            page_edit.value = value;
            page_edit.cursor = cursor;
            page_edit.highlight = highlight;
        }
        ok
    }
    /// ArrowUp and ArrowDown move a visual line, keeping the column.
    fn book_move_line(&mut self, dir: isize) {
        let shift = self.has_shift_down();
        let (text, cursor) = match self.book.as_ref() {
            Some(BookScreen::Edit {
                pages,
                page,
                page_edit,
                ..
            }) => (&pages[*page], page_edit.cursor),
            _ => return,
        };
        let rows = self.page_rows(text);
        let (x, line) = self.caret_on(text, &rows, cursor);
        let next = (line as isize + dir).clamp(0, rows.len() as isize - 1) as usize;
        let (start, end) = rows[next];
        let slice = &text[byte_index(text, start)..byte_index(text, end)];
        // MultilineTextField.LINE_SEEK_PIXEL_BIAS: vanilla biases this seek, not the drawn caret.
        let pos = start + self.gui.atlas.font.fit(slice, x + 2.0);
        if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            page_edit.set_cursor(pos, shift);
        }
    }
    /// Home and End: the start or end of the visual line holding the caret
    /// (`getCursorLineView`'s beginIndex and endIndex).
    fn book_line_edge(&mut self, end: bool) {
        let shift = self.has_shift_down();
        let (text, cursor) = match self.book.as_ref() {
            Some(BookScreen::Edit {
                pages,
                page,
                page_edit,
                ..
            }) => (&pages[*page], page_edit.cursor),
            _ => return,
        };
        let rows = self.page_rows(text);
        let (_, line) = self.caret_on(text, &rows, cursor);
        let (start, stop) = rows[line];
        if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            page_edit.set_cursor(if end { stop } else { start }, shift);
        }
    }
    /// Wrapped rows of a page as character ranges, the same breaks as `font.split`.
    fn page_rows(&self, page: &str) -> Vec<(usize, usize)> {
        let font = &self.gui.atlas.font;
        let chars: Vec<char> = page.chars().collect();
        let mut rows = Vec::new();
        let mut start = 0;
        while start < chars.len() {
            let mut end = chars.len();
            let mut next = chars.len();
            let mut last_space = None;
            for i in start..chars.len() {
                if chars[i] == '\n' {
                    end = i;
                    next = i + 1;
                    break;
                }
                if chars[i] == ' ' {
                    last_space = Some(i);
                }
                let slice: String = chars[start..=i].iter().collect();
                if font.width(&slice) > 114.0 {
                    match last_space {
                        Some(s) if s > start => {
                            end = s;
                            next = s + 1;
                        }
                        _ => {
                            end = i.max(start + 1);
                            next = end;
                        }
                    }
                    break;
                }
            }
            rows.push((start, end));
            start = next;
            if start == chars.len() && chars.last() == Some(&'\n') {
                rows.push((chars.len(), chars.len()));
            }
        }
        if rows.is_empty() {
            rows.push((0, 0));
        }
        rows
    }
    /// GUI x of the caret and the row it sits on.
    fn caret_on(&self, page: &str, rows: &[(usize, usize)], cursor: usize) -> (f32, usize) {
        for (i, &(start, end)) in rows.iter().enumerate() {
            if cursor <= end || i + 1 == rows.len() {
                let take = cursor.saturating_sub(start).min(end.saturating_sub(start));
                let prefix = &page[byte_index(page, start)..byte_index(page, start + take)];
                return (self.gui.atlas.font.width(prefix), i);
            }
        }
        (0.0, 0)
    }
    fn page_index_at(&self, page: &str, local_x: f32, local_y: f32) -> usize {
        let rows = self.page_rows(page);
        let line = (local_y / 9.0).floor().max(0.0) as usize;
        let line = line.min(rows.len().saturating_sub(1));
        let (start, end) = rows[line];
        let slice = &page[byte_index(page, start)..byte_index(page, end)];
        start + self.gui.atlas.font.fit(slice, local_x.max(0.0))
    }
    /// A click on the centred title (`EditBox.onClick`).
    fn book_title_click(&mut self, field_x: f32, mx: f32) {
        let shift = self.has_shift_down();
        let Some(BookScreen::Edit {
            title, title_edit, ..
        }) = self.book.as_mut()
        else {
            return;
        };
        let tx = field_x + ((114.0 - self.gui.atlas.font.width(title)) / 2.0).floor();
        let rel = (mx - tx).max(0.0);
        let pos = self.gui.atlas.font.fit(title, rel);
        title_edit.set_cursor(pos, shift);
    }
    /// A click on the open page (`MultiLineEditBox.onClick`): a double click
    /// selects the word before the cursor and leaves the cursor where it is.
    fn book_page_click(&mut self, origin_x: f32, origin_y: f32, mx: f32, my: f32, double: bool) {
        if double {
            if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
                page_edit.select_word_at_cursor();
            }
            return;
        }
        let shift = self.has_shift_down();
        let text = match self.book.as_ref() {
            Some(BookScreen::Edit { pages, page, .. }) => &pages[*page],
            _ => return,
        };
        let pos = self.page_index_at(text, mx - origin_x, my - origin_y);
        if let Some(BookScreen::Edit { page_edit, .. }) = self.book.as_mut() {
            page_edit.set_cursor(pos, shift);
        }
    }
    /// The page buttons (`pageForward` adds a page while editing).
    fn turn_page(&mut self, forward: bool) {
        let mut lectern_page = None;
        match self.book.as_mut() {
            Some(BookScreen::Edit {
                pages,
                page,
                page_edit,
                ..
            }) => {
                let before = *page;
                if forward {
                    if *page + 1 >= pages.len() && pages.len() < MAX_PAGES {
                        pages.push(String::new());
                    }
                    if *page + 1 < pages.len() {
                        *page += 1;
                    }
                } else if *page > 0 {
                    *page -= 1;
                }
                if *page != before {
                    page_edit.set_value(&pages[*page]);
                }
            }
            Some(BookScreen::View {
                lectern: Some(key), ..
            }) => lectern_page = Some(*key),
            Some(BookScreen::View { pages, page, .. }) => {
                if forward && *page + 1 < pages.len() {
                    *page += 1;
                } else if !forward && *page > 0 {
                    *page -= 1;
                }
            }
            None => return,
        }
        // LecternScreen's page buttons click the menu's (1 back, 2 forward);
        // the page turns with the server's data slot and level event 1043.
        if let Some(key) = lectern_page {
            self.lectern_button(key, if forward { 2 } else { 1 });
            return;
        }
        // `PageButton.playDownSound`: `SimpleSoundInstance.forUI(BOOK_PAGE_TURN,
        // 1.0F)`, on the UI source at 0.25 volume.
        self.audio
            .play_ui("minecraft:item.book.page_turn", 1.0, 0.25);
    }
    fn set_lectern_powered(&mut self, key: (i32, i32, i32), powered: bool) {
        self.set_lectern_property(key, "powered", powered);
        let p = BlockPos::new(key.0, key.1, key.2);
        let state = self.world.block(key.0, key.1, key.2);
        self.with_level(|b, level, ticks| {
            b.lectern_update_below(level, ticks, p, state);
        });
    }
    /// `LecternBlock.resetBookState`: `POWERED=false` and `HAS_BOOK` in one
    /// `setBlockAndUpdate`, the `block_change` post, then `updateBelow` on
    /// the block below with its orientation. A book placed on a lectern a
    /// command left powered (`LecternBlock.placeBook` calls this too) loses
    /// the signal, as a book taken off does.
    fn reset_lectern_book_state(&mut self, key: (i32, i32, i32), has_book: bool, who: Option<Who>) {
        let state = self.world.block(key.0, key.1, key.2);
        let registry = &self.pack.assets.registry;
        if let Some(mut s) = registry.state(state).cloned()
            && s.properties.contains_key("has_book")
        {
            s.properties.insert("powered".into(), "false".into());
            s.properties.insert("has_book".into(), has_book.to_string());
            if let Some(new) = registry.id(&s) {
                let p = BlockPos::new(key.0, key.1, key.2);
                self.with_level(|b, level, ticks| {
                    b.set_block(level, ticks, p, new, level_flags::UPDATE_ALL)
                });
            }
        }
        let after = self.world.block(key.0, key.1, key.2);
        self.post_block_game_event(
            "minecraft:block_change",
            [key.0, key.1, key.2],
            who,
            Some(after),
        );
        let p = BlockPos::new(key.0, key.1, key.2);
        self.with_level(|b, level, ticks| {
            b.lectern_update_below(level, ticks, p, state);
        });
    }
    fn set_lectern_property(&mut self, key: (i32, i32, i32), name: &str, value: bool) {
        let state = self.world.block(key.0, key.1, key.2);
        let registry = &self.pack.assets.registry;
        let Some(mut s) = registry.state(state).cloned() else {
            return;
        };
        if !s.properties.contains_key(name) {
            return;
        }
        s.properties.insert(name.into(), value.to_string());
        if let Some(new) = registry.id(&s) {
            let p = BlockPos::new(key.0, key.1, key.2);
            self.with_level(|b, level, ticks| {
                b.set_block(level, ticks, p, new, level_flags::UPDATE_ALL)
            });
        }
    }
    /// The 2-tick pulses of turned lecterns.
    pub(super) fn tick_lecterns(&mut self) {
        self.follow_lectern();
        let mut done = Vec::new();
        for (key, left) in &mut self.block_activity.lectern_pulses {
            *left -= 1;
            if *left <= 0 {
                done.push(*key);
            }
        }
        self.block_activity
            .lectern_pulses
            .retain(|(_, left)| *left > 0);
        for key in done {
            self.set_lectern_powered(key, false);
        }
    }
    /// `LecternBlock.getStateForPlacement`: a lectern placed from an item
    /// whose `block_entity_data` holds a `Book`, by a placer who may use
    /// game-master blocks, starts with `has_book` on. It runs before the
    /// item's `block_state` component, which vanilla applies afterwards and
    /// which may set `has_book` back. Returns the state to go on with.
    pub(super) fn lectern_placed(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        stack: &ItemStack,
        game_master: bool,
    ) -> horizon_client::Result<BlockStateId> {
        if !game_master
            || !block_entity_item::carries_book(stack)
            || !is_lectern(&self.res.facts().get(state).name)
        {
            return Ok(state);
        }
        match self.with_props(state, &[("has_book", "true")]) {
            Some(new) if new != state => {
                self.level_set(pos, new)?;
                Ok(new)
            }
            _ => Ok(state),
        }
    }
    /// `LecternBlock.useItemOn`: a book goes onto an empty lectern.
    pub(super) fn use_lectern(&mut self, pos: [i32; 3], held: Option<&ItemStack>) -> bool {
        let key = (pos[0], pos[1], pos[2]);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !is_lectern(&self.res.facts().get(state).name) {
            return false;
        }
        let has_book = matches!(self.world.block_entities.get(&key), Some(BlockEntity::Lectern(l)) if l.book.is_some());
        // `LecternBlock.useItemOn`: `ItemTags.LECTERN_BOOKS`, which a data
        // pack can add its own books to, not only the two vanilla items.
        let Some(book) = held.filter(|h| {
            world_items!(self)
                .item_tags
                .get("minecraft:lectern_books")
                .is_some_and(|books| books.contains(&*h.item))
        }) else {
            return false;
        };
        if has_book {
            return false;
        }
        let mut one = self.one_from_hand(book);
        // `LecternBlockEntity.setBook` from `placeBook`: the placer is the context.
        let placer = match self.lan_acting {
            Some(conn) => Some(Target::Guest(conn)),
            None => self.player.is_some().then_some(Target::Player),
        };
        self.resolve_lectern_book(&mut one, pos, placer);
        self.world.block_entities.insert(
            key,
            BlockEntity::Lectern(Lectern {
                book: Some(one),
                page: 0,
            }),
        );
        self.reset_lectern_book_state(key, true, self.remote.is_none().then_some(Who::Player));
        if !self.creative {
            self.consume_held_for_transfer();
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        self.audio
            .play("minecraft:item.book.put", Some(at), 1.0, 1.0);
        self.container_changed(key);
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_insert_lectern_book(player, &name, pos, &book.item);
        }
        true
    }
    /// `LecternBlock.openScreen`: reading the lectern's book (`award_stat` false for a spectator).
    pub(super) fn open_lectern(&mut self, pos: [i32; 3], award_stat: bool) -> bool {
        let key = (pos[0], pos[1], pos[2]);
        let (stored_page, mut book) = match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Lectern(l)) => match l.book.take() {
                Some(book) => (l.page, book),
                None => return false,
            },
            _ => return false,
        };
        // A book a save loaded before this resolution ran is resolved now, with
        // `createCommandSourceStack`'s lectern source, and stored resolved.
        self.resolve_lectern_book(&mut book, pos, None);
        let pages = view_pages(book.data());
        let page = (stored_page.max(0) as usize).min(pages.len().saturating_sub(1));
        if let Some(BlockEntity::Lectern(l)) = self.world.block_entities.get_mut(&key) {
            l.book = Some(book);
        }
        if award_stat {
            self.award_custom_stat("interact_with_lectern", 1);
        }
        self.open_book(BookScreen::View {
            pages,
            page,
            lectern: Some(key),
        });
        true
    }
    /// A `LecternMenu` button of the open lectern screen: on a server it is
    /// sent (`handleInventoryButtonClick`); here the lectern's menu takes it
    /// with the player's inventory, and the screen follows the block entity.
    fn lectern_button(&mut self, key: (i32, i32, i32), id: i32) {
        if self.remote.is_some() {
            let _ = self.remote_button_click(id);
            return;
        }
        let Some(mut menu) = self.lectern_menu(key) else {
            return;
        };
        for i in 0..36 {
            menu.set_player_item(i, self.inventory[i].clone());
        }
        menu.set_player_item(40, self.offhand.clone());
        menu.creative = self.creative;
        menu.selected = self.selected;
        menu.may_build = self.may_build();
        if !menu.button(&self.menu_env(), id) {
            return;
        }
        for i in 0..36 {
            self.inventory[i] = menu.player_item(i).cloned();
        }
        self.offhand = menu.player_item(40).cloned();
        for stack in std::mem::take(&mut menu.dropped) {
            self.player_drop(stack);
        }
        if let Some(book) = self.lectern_menu_done(key, &menu) {
            self.lectern_book_taken(key, &book);
        }
        self.follow_lectern();
    }
    /// Let listeners inspect the book before borrowing the menu or the player's
    /// inventory. A listener can replace either the book or the whole lectern.
    pub(super) fn approve_lectern_take(
        &mut self,
        key: (i32, i32, i32),
    ) -> Option<(mod_api::BlockEntityRef, ItemStack)> {
        let player = self.native_acting_player()?;
        let level = self.level(self.dim.id())?;
        let lectern = self.block_entity(level, [key.0, key.1, key.2])?;
        let BlockEntity::Lectern(l) = self.world.block_entities.get(&key)? else {
            return None;
        };
        let book = l.book.clone()?;
        let mut canceled = false;
        self.native_player_take_lectern_book_pre(player, lectern, &book, &mut canceled);
        (!canceled && self.native_acting_player() == Some(player)).then_some((lectern, book))
    }

    /// Finish the guest turn before this check. Other callbacks can still
    /// replace the approved book while the server restores the reader.
    pub(super) fn same_lectern_book(
        &self,
        key: (i32, i32, i32),
        (lectern, book): (mod_api::BlockEntityRef, ItemStack),
    ) -> bool {
        self.level(self.dim.id())
            .and_then(|level| self.block_entity(level, [key.0, key.1, key.2]))
            == Some(lectern)
            // Stack equality deliberately ignores provenance. A listener may
            // swap in another tracked copy of the same edition.
            && matches!(self.world.block_entities.get(&key),
                Some(BlockEntity::Lectern(l)) if l.book.as_ref().is_some_and(|current| {
                    current == &book && current.stack_id.same_id(book.stack_id)
                }))
    }

    pub(super) fn lectern_book_taken(&mut self, key: (i32, i32, i32), book: &ItemStack) {
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_take_lectern_book(player, &name, [key.0, key.1, key.2], &book.item);
        }
    }

    /// LecternScreen's Take Book: the menu's button 3. The book leaves the
    /// lectern, so the screen closes (the server closes the menu once the
    /// book is gone; a server's client closes at once rather than wait).
    fn take_lectern_book(&mut self, key: (i32, i32, i32)) {
        if self.remote.is_none()
            && self.lan_acting_uuid.is_some()
            && self.may_build()
            && mod_api::__private::listened(mod_api::HookId::PlayerTakeLecternBookPre)
            && !self
                .approve_lectern_take(key)
                .is_some_and(|approved| self.same_lectern_book(key, approved))
        {
            return;
        }
        self.lectern_button(key, 3);
        if self.may_build()
            && matches!(
                self.book,
                Some(BookScreen::View {
                    lectern: Some(_),
                    ..
                })
            )
        {
            self.close_book();
        }
    }
    /// The `book` control command: a button of the open book or lectern
    /// screen (the page arrows, Take Book, Done), then its page.
    pub(super) fn book_control(
        &mut self,
        action: Option<&str>,
    ) -> horizon_client::Result<serde_json::Value> {
        let lectern = match &self.book {
            Some(BookScreen::View { lectern, .. }) => *lectern,
            Some(BookScreen::Edit { .. }) => None,
            None => return Err("no book is open".into()),
        };
        match action {
            None => {}
            Some("next") => self.turn_page(true),
            Some("back") => self.turn_page(false),
            Some("take") => match lectern {
                Some(key) => self.take_lectern_book(key),
                None => return Err("not a lectern".into()),
            },
            // The book and quill's buttons: Sign, then Sign and Close; Done
            // (which saves), then Cancel.
            Some("sign") => match self.book.as_mut() {
                Some(BookScreen::Edit {
                    signing: true,
                    title,
                    ..
                }) if !horizon_core::java_character::is_blank(title) => self.save_book(true),
                Some(BookScreen::Edit { .. }) => self.set_book_signing(true),
                _ => return Err("not a book and quill".into()),
            },
            Some("done") => match self.book.as_mut() {
                Some(BookScreen::Edit { signing: true, .. }) => {
                    self.set_book_signing(false);
                }
                Some(BookScreen::Edit { .. }) => self.save_book(false),
                _ => self.close_book(),
            },
            Some(other) => return Err(format!("unknown book button {other}").into()),
        }
        Ok(match &self.book {
            Some(BookScreen::View {
                pages,
                page,
                lectern,
            }) => serde_json::json!({
                "page": page, "pages": pages.len(), "lectern": lectern.map(|k| [k.0, k.1, k.2]),
            }),
            Some(BookScreen::Edit { pages, page, .. }) => {
                serde_json::json!({ "page": page, "pages": pages.len(), "lectern": null })
            }
            None => serde_json::json!({ "closed": true }),
        })
    }
    /// A server's `minecraft:lectern` menu: LecternScreen, its book and
    /// page to come (`remote_lectern_book`, `remote_lectern_page`).
    pub(super) fn remote_open_lectern(&mut self, key: (i32, i32, i32)) {
        self.open_book(BookScreen::View {
            pages: Vec::new(),
            page: 0,
            lectern: Some(key),
        });
    }
    /// `LecternScreen.bookChanged`: the menu's book slot.
    pub(super) fn remote_lectern_book(&mut self, book: Option<ItemStack>) {
        if let Some(BookScreen::View {
            lectern: Some(_),
            pages,
            page,
        }) = self.book.as_mut()
        {
            *pages = view_pages(book.as_ref().and_then(ItemStack::data));
            *page = (*page).min(pages.len().saturating_sub(1));
        }
    }
    /// `LecternScreen.pageChanged`: the menu's page data slot.
    pub(super) fn remote_lectern_page(&mut self, value: i32) {
        if let Some(BookScreen::View {
            lectern: Some(_),
            pages,
            page,
        }) = self.book.as_mut()
        {
            *page = (value.max(0) as usize).min(pages.len().saturating_sub(1));
        }
    }
    /// `LecternMenu` over the lectern at `key` (the menu engine, for the
    /// local player and LAN guests alike): its book and page.
    pub(super) fn lectern_menu(&self, key: (i32, i32, i32)) -> Option<Menu> {
        let Some(BlockEntity::Lectern(l)) = self.world.block_entities.get(&key) else {
            return None;
        };
        let mut menu = Menu::new(Kind::Lectern);
        menu.set_registry_id(Some("minecraft:lectern"));
        menu.set_slot(&self.menu_env(), 0, l.book.clone());
        menu.data[0] = l.page;
        Some(menu)
    }
    /// The lectern menu's book and page back in the block entity: a new page
    /// is `LecternBlock.signalPageChange` (the 2-tick pulse, level event
    /// 1043), a book gone `onBookItemRemove` (`resetBookState`).
    /// Return the removed book so its notice follows both the menu and the
    /// block entity changes, including on the server handling a guest's button.
    pub(super) fn lectern_menu_done(
        &mut self,
        key: (i32, i32, i32),
        menu: &Menu,
    ) -> Option<ItemStack> {
        let BlockEntity::Lectern(l) = self.world.block_entities.get_mut(&key)? else {
            return None;
        };
        let before = l.page;
        let previous = std::mem::replace(&mut l.book, menu.slot(0).cloned());
        l.page = menu.data[0];
        if previous.is_some() && l.book.is_none() {
            self.reset_lectern_book_state(key, false, None);
            self.container_changed(key);
            return previous;
        }
        if menu.data[0] != before {
            self.set_lectern_powered(key, true);
            // LecternBlock` schedules a block tick to clear POWERED; the
            // saved tick restores the pulse after a reload or unload.
            self.with_level(|b, level, ticks| {
                b.schedule_tick(level, ticks, BlockPos::new(key.0, key.1, key.2), 2)
            });
            self.block_activity.lectern_pulses.push((key, 2));
            self.level_event_at(1043, [key.0, key.1, key.2], 0);
            self.container_changed(key);
            if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
            {
                self.native_player_lectern_page_change(
                    player,
                    &name,
                    [key.0, key.1, key.2],
                    menu.data[0],
                );
            }
        }
        None
    }
    /// The open lectern screen follows its block entity (`LecternScreen`'s
    /// menu listener): the page, and closing once the book is gone or the
    /// player is out of `LecternMenu.stillValid`'s reach.
    pub(super) fn follow_lectern(&mut self) {
        let Some(BookScreen::View {
            lectern: Some(key), ..
        }) = self.book.as_ref()
        else {
            return;
        };
        if self.remote.is_some() {
            return;
        }
        let key = *key;
        // `LecternMenu.stillValid` -> `LecternBlockEntity$1.stillValid`:
        // `Container.stillValidBlockEntity` (the same block entity) and
        // `hasBook()`, plus the player's reach with the 4-block buffer.
        let has_book = matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Lectern(l)) if l.book.is_some()
        );
        let in_reach = self.within_block_interaction_range([key.0, key.1, key.2], 4.0);
        if !has_book || !in_reach {
            self.close_book();
            return;
        }
        let Some(BookScreen::View { page, pages, .. }) = self.book.as_mut() else {
            return;
        };
        if let Some(BlockEntity::Lectern(l)) = self.world.block_entities.get(&key) {
            *page = (l.page.max(0) as usize).min(pages.len().saturating_sub(1));
        }
    }
    pub(super) fn book_click(&mut self, size: [u32; 2]) {
        let b = HudBatch::new(size, self.settings.gui_scale_inputs());
        let (w, left) = (b.width, ((b.width - 192.0) / 2.0).floor());
        let (mx, my) = self.cursor.input();
        // MouseHandler: a click within 250 ms of the last one on this screen is a double click.
        let now = std::time::Instant::now();
        let double = self
            .book_last_click
            .is_some_and(|at| now.duration_since(at).as_millis() < 250);
        self.book_last_click = Some(now);
        let inside =
            |x: f32, y: f32, bw: f32, bh: f32| mx >= x && my >= y && mx < x + bw && my < y + bh;
        let click = |game: &mut Self| {
            game.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0)
        };
        match &self.book {
            Some(BookScreen::Edit {
                signing: true,
                title,
                ..
            }) => {
                let blank = horizon_core::java_character::is_blank(title);
                if inside(w / 2.0 - 100.0, 196.0, 98.0, 20.0) && !blank {
                    click(self);
                    self.save_book(true);
                } else if inside(w / 2.0 + 2.0, 196.0, 98.0, 20.0) {
                    click(self);
                    self.set_book_signing(false);
                } else if inside(left + 36.0, 50.0, 114.0, 9.0) {
                    self.book_title_click(left + 36.0, mx);
                }
            }
            Some(BookScreen::Edit { page, .. }) => {
                let page = *page;
                if inside(left + 116.0, 159.0, 23.0, 13.0) {
                    self.turn_page(true);
                } else if page > 0 && inside(left + 43.0, 159.0, 23.0, 13.0) {
                    self.turn_page(false);
                } else if inside(w / 2.0 - 100.0, 196.0, 98.0, 20.0) {
                    click(self);
                    self.set_book_signing(true);
                } else if inside(w / 2.0 + 2.0, 196.0, 98.0, 20.0) {
                    click(self);
                    self.save_book(false);
                } else if inside(left + 36.0, 32.0, 114.0, 14.0 * 9.0) {
                    self.book_page_click(left + 36.0, 32.0, mx, my, double);
                }
            }
            Some(BookScreen::View {
                pages,
                page,
                lectern,
            }) => {
                let (page, count, lectern) = (*page, pages.len(), *lectern);
                // The text's click event first, then the buttons.
                if let Some(link) = pages.get(page).and_then(|t| self.book_link_at(t, left)) {
                    self.book_follow_link(link, count, lectern);
                } else if page + 1 < count && inside(left + 116.0, 159.0, 23.0, 13.0) {
                    self.turn_page(true);
                } else if page > 0 && inside(left + 43.0, 159.0, 23.0, 13.0) {
                    self.turn_page(false);
                } else if let Some(key) = lectern.filter(|_| self.may_build()) {
                    if inside(w / 2.0 - 100.0, 196.0, 98.0, 20.0) {
                        click(self);
                        self.close_book();
                    } else if inside(w / 2.0 + 2.0, 196.0, 98.0, 20.0) {
                        click(self);
                        self.take_lectern_book(key);
                    }
                } else if inside((w - 200.0) / 2.0, 196.0, 200.0, 20.0) {
                    click(self);
                    self.close_book();
                }
            }
            None => {}
        }
    }
    pub(super) fn draw_book(
        &mut self,
        batch: &mut HudBatch,
        view: Option<&mod_api::ScreenView<'_>>,
    ) {
        let mut hovered = None;
        // Focus flags follow keyboard focus transitions (Tab), not only input.
        let typing_allowed =
            editor_typing_allowed(self.pad.menu.keyboard, self.pad.menu.focus.map(|f| f.kind));
        if let Some(BookScreen::Edit {
            title_edit,
            page_edit,
            ..
        }) = self.book.as_mut()
        {
            title_edit.focused = typing_allowed;
            page_edit.focused = typing_allowed;
        }
        let Some(book) = &self.book else { return };
        let atlas = &self.gui.atlas;
        let w = batch.width;
        let (mx, my) = self.cursor.pixel();
        let hover =
            |x: f32, y: f32, bw: f32, bh: f32| mx >= x && my >= y && mx < x + bw && my < y + bh;
        self.render_transparent_background("book", batch);
        let left = ((w - 192.0) / 2.0).floor();
        let top = 2.0;
        if let Some(mut r) = atlas.sprites.get("gui/book").copied() {
            let (du, dv) = ((r.u1 - r.u0) / r.w as f32, (r.v1 - r.v0) / r.h as f32);
            r.u1 = r.u0 + 192.0 * du;
            r.v1 = r.v0 + 192.0 * dv;
            batch.rect_uv(left, top, 192.0, 192.0, r, u32::MAX);
        }
        if let Some(view) = view {
            self.native_screen_render_background(batch, view);
        }
        // The page, or the signing title on it: a field to a controller, which opens its keyboard.
        if matches!(book, BookScreen::Edit { .. }) {
            widgets::target_as(
                [
                    left + BOOK_TEXT[0],
                    top + BOOK_TEXT[1],
                    BOOK_TEXT[2],
                    BOOK_TEXT[3],
                ],
                widgets::Kind::Field,
            );
        }
        let tr = |key: &str, fallback: &str| self.translate_with_fallback(key, fallback);
        let page_buttons = |batch: &mut HudBatch, back: bool, forward: bool| {
            for (show, x, name) in [
                (forward, 116.0, "page_forward"),
                (back, 43.0, "page_backward"),
            ] {
                if show {
                    let sprite = if hover(left + x, top + 157.0, 23.0, 13.0) {
                        format!("gui/sprites/widget/{name}_highlighted")
                    } else {
                        format!("gui/sprites/widget/{name}")
                    };
                    batch.sprite(atlas, &sprite, left + x, top + 157.0);
                }
            }
        };
        let indicator = |batch: &mut HudBatch, page: usize, count: usize| {
            // BookViewScreen.getPageNumberMessage: 26.3's en_us template is
            // positional ("Page %1$s of %2$s").
            let text = horizon_protocol::text::format_java(
                &tr("book.pageIndicator", "Page %1$s of %2$s"),
                &[(page + 1).to_string(), count.max(1).to_string()],
            );
            let tw = HudBatch::text_width(atlas, &text);
            batch.text(atlas, &text, left + 148.0 - tw, top + 16.0, BLACK, false);
        };
        // PageButton: a button named for where it turns, there while it can;
        // the view adds the forward one first, the editor the back one.
        let page_narratables = |back: bool, forward: bool, view: bool| {
            let back = (back, 43.0, "book.page_button.previous");
            let forward = (forward, 116.0, "book.page_button.next");
            let order = if view {
                [forward, back]
            } else {
                [back, forward]
            };
            for (show, x, key) in order {
                if show {
                    widgets::narratable(|| {
                        let rect = [left + x, top + 157.0, 23.0, 13.0];
                        Narratable::button(screen_info::tr(key, &[]), rect, true)
                            .hovered(hover(rect[0], rect[1], rect[2], rect[3]))
                            .order(i32::from(view))
                    });
                }
            }
        };
        let button = |batch: &mut HudBatch, x: f32, bw: f32, label: &str, active: bool| {
            ui::button(
                batch,
                atlas,
                x,
                196.0,
                bw,
                20.0,
                &Text::literal(label),
                active,
                hover(x, 196.0, bw, 20.0),
            );
        };
        let action_button = |batch: &mut HudBatch, action, x: f32, bw: f32, label: &str| {
            ui::action_button(
                batch,
                atlas,
                action,
                x,
                196.0,
                bw,
                20.0,
                &Text::literal(label),
                true,
                hover(x, 196.0, bw, 20.0),
            );
        };
        match book {
            BookScreen::Edit {
                signing: true,
                title,
                title_edit,
                ..
            } => {
                // BookSignScreen: its title, and the title box focused.
                widgets::begin_screen(|| {
                    ScreenInfo::new("book/sign", screen_info::tr("book.sign.title", &[]))
                });
                widgets::narratable(|| {
                    let rect = [((w - 114.0) / 2.0).floor() - 3.0, 50.0, 114.0, 20.0];
                    Narratable::edit_box(
                        screen_info::tr("book.sign.titlebox", &[]),
                        title_edit.value.clone(),
                        rect,
                    )
                    .focused(title_edit.focused)
                });
                let edit = tr("book.editTitle", "Enter Book Title:");
                let tw = HudBatch::text_width(atlas, &edit);
                batch.text(
                    atlas,
                    &edit,
                    left + 36.0 + (114.0 - tw) / 2.0,
                    34.0,
                    BLACK,
                    false,
                );
                // The title box: an unbordered, centred EditBox of 114 with
                // black text and no shadow; the value alone is centred, the
                // cursor follows it.
                let value = &title_edit.value;
                let x = left + 36.0;
                let tx = x + ((114.0 - HudBatch::text_width(atlas, value)) / 2.0).floor();
                batch.text(atlas, value, tx, 50.0, BLACK, false);
                if title_edit.cursor != title_edit.highlight {
                    let (a, b) = (
                        title_edit.cursor.min(title_edit.highlight),
                        title_edit.cursor.max(title_edit.highlight),
                    );
                    let pre: String = value.chars().take(a).collect();
                    let sel: String = value.chars().skip(a).take(b - a).collect();
                    let sx = tx + HudBatch::text_width(atlas, &pre);
                    batch.text_highlight(
                        atlas,
                        (sx, 49.0, HudBatch::text_width(atlas, &sel), 11.0),
                        true,
                    );
                }
                if title_edit.cursor_visible() {
                    let pre: String = value.chars().take(title_edit.cursor).collect();
                    batch.fill(
                        atlas,
                        tx + HudBatch::text_width(atlas, &pre),
                        49.0,
                        1.0,
                        9.0,
                        BLACK,
                    );
                }
                // BookSignScreen: `owner.getName()`, the account's name on a server.
                let owner = self.book_sign_author();
                let by = tr("book.byAuthor", "by %1$s").replace("%1$s", owner);
                let tw = HudBatch::text_width(atlas, &by);
                batch.text(
                    atlas,
                    &by,
                    left + 36.0 + (114.0 - tw) / 2.0,
                    60.0,
                    rgba(64, 64, 64, 255),
                    false,
                );
                let warning = tr(
                    "book.finalizeWarning",
                    "Note! When you sign the book, it will no longer be editable.",
                );
                for (i, line) in atlas
                    .font
                    .split(&Text::literal(&warning), 114.0)
                    .iter()
                    .enumerate()
                {
                    batch.text_styled(
                        atlas,
                        line,
                        left + 36.0,
                        82.0 + i as f32 * 9.0,
                        BLACK,
                        false,
                    );
                }
                let sign_enabled = !horizon_core::java_character::is_blank(title);
                if sign_enabled {
                    widgets::target_as([w / 2.0 - 100.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                }
                widgets::target_as([w / 2.0 + 2.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                button(
                    batch,
                    w / 2.0 - 100.0,
                    98.0,
                    &tr("book.finalizeButton", "Sign and Close"),
                    sign_enabled,
                );
                action_button(
                    batch,
                    widgets::Action::Cancel,
                    w / 2.0 + 2.0,
                    98.0,
                    &tr("gui.cancel", "Cancel"),
                );
            }
            BookScreen::Edit {
                pages,
                page,
                page_edit,
                ..
            } => {
                widgets::begin_screen(|| {
                    screen_info::book_edit(*page, pages.len(), &screen_info::tr)
                });
                // The page's MultiLineEditBox (no message), focused, then the
                // page buttons.
                widgets::narratable(|| {
                    let rect = [((w - 114.0) / 2.0).floor() - 8.0, 28.0, 122.0, 134.0];
                    Narratable::edit_box("", pages[*page].clone(), rect).focused(page_edit.focused)
                });
                // Page back button: only when page > 0
                if *page > 0 {
                    widgets::target_as(
                        [left + 43.0, top + 157.0, 23.0, 13.0],
                        widgets::Kind::Button,
                    );
                }
                // Page forward button: always in Edit mode
                widgets::target_as(
                    [left + 116.0, top + 157.0, 23.0, 13.0],
                    widgets::Kind::Button,
                );
                page_narratables(*page > 0, true, false);
                indicator(batch, *page, pages.len());
                let text = &pages[*page];
                let lines = self.book_lines(text);
                for (i, line) in lines.iter().take(LINES).enumerate() {
                    batch.text_styled(
                        atlas,
                        line,
                        left + 36.0,
                        top + 30.0 + i as f32 * 9.0,
                        BLACK,
                        false,
                    );
                }
                let rows = self.page_rows(text);
                let (sel_a, sel_b) = (
                    page_edit.cursor.min(page_edit.highlight),
                    page_edit.cursor.max(page_edit.highlight),
                );
                if sel_a != sel_b {
                    let chars: Vec<char> = text.chars().collect();
                    for (i, &(start, end)) in rows.iter().enumerate().take(LINES) {
                        let from = sel_a.max(start);
                        let to = sel_b.min(end);
                        if from >= to {
                            continue;
                        }
                        let pre: String = chars[start..from].iter().collect();
                        let sel: String = chars[from..to].iter().collect();
                        batch.text_highlight(
                            atlas,
                            (
                                left + 36.0 + atlas.font.width(&pre),
                                top + 29.0 + i as f32 * 9.0,
                                atlas.font.width(&sel),
                                9.0,
                            ),
                            true,
                        );
                    }
                }
                if page_edit.cursor_visible() {
                    let (x, row) = self.caret_on(text, &rows, page_edit.cursor);
                    batch.fill(
                        atlas,
                        left + 36.0 + x,
                        top + 29.0 + row as f32 * 9.0,
                        1.0,
                        9.0,
                        BLACK,
                    );
                }
                page_buttons(batch, *page > 0, true);
                widgets::target_as([w / 2.0 - 100.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                widgets::target_as([w / 2.0 + 2.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                button(
                    batch,
                    w / 2.0 - 100.0,
                    98.0,
                    &tr("book.signButton", "Sign"),
                    true,
                );
                action_button(
                    batch,
                    widgets::Action::Done,
                    w / 2.0 + 2.0,
                    98.0,
                    &tr("gui.done", "Done"),
                );
            }
            BookScreen::View {
                pages,
                page,
                lectern,
            } => {
                widgets::begin_screen(|| {
                    let text = pages.get(*page).map(Text::plain).unwrap_or_default();
                    screen_info::book_view(*page, pages.len(), &text, &screen_info::tr)
                });
                // createMenuControls comes before createPageControlButtons
                // (forward, then back).
                page_narratables(*page > 0, *page + 1 < pages.len(), true);
                indicator(batch, *page, pages.len());
                if *page > 0 {
                    widgets::target_as(
                        [left + 43.0, top + 157.0, 23.0, 13.0],
                        widgets::Kind::Button,
                    );
                }
                if *page + 1 < pages.len() {
                    widgets::target_as(
                        [left + 116.0, top + 157.0, 23.0, 13.0],
                        widgets::Kind::Button,
                    )
                }
                if let Some(text) = pages.get(*page) {
                    for (i, line) in self.page_lines(text).iter().take(LINES).enumerate() {
                        batch.text_styled(
                            atlas,
                            line,
                            left + 36.0,
                            top + 30.0 + i as f32 * 9.0,
                            BLACK,
                            false,
                        );
                    }
                }
                page_buttons(batch, *page > 0, *page + 1 < pages.len());
                // LecternScreen.createMenuControls: Done and Take Book only with build permission, else BookViewScreen wide Done
                if lectern.is_some() && self.may_build() {
                    widgets::target_as([w / 2.0 - 100.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                    widgets::target_as([w / 2.0 + 2.0, 196.0, 98.0, 20.0], widgets::Kind::Button);
                    // Done button
                    action_button(
                        batch,
                        widgets::Action::Done,
                        w / 2.0 - 100.0,
                        98.0,
                        &tr("gui.done", "Done"),
                    );
                    button(
                        batch,
                        w / 2.0 + 2.0,
                        98.0,
                        &tr("lectern.take_book", "Take Book"),
                        true,
                    );
                } else {
                    // Wide Done for non-lectern view
                    action_button(
                        batch,
                        widgets::Action::Done,
                        (w - 200.0) / 2.0,
                        200.0,
                        &tr("gui.done", "Done"),
                    );
                    widgets::target_as(
                        [(w - 200.0) / 2.0, 196.0, 200.0, 20.0],
                        widgets::Kind::Button,
                    );
                }
                // HoveredTextEffects.TOOLTIP_AND_CURSOR: the hovered words' hover
                // event, drawn as the chat draws it (componentHoverEffect).
                hovered = pages.get(*page).and_then(|t| self.book_style_at(t, left));
            }
        }
        if let Some(view) = view {
            self.native_screen_render_foreground(batch, view);
        }
        if let Some(style) = hovered {
            if let Some(cursor) = link_cursor(&style) {
                horizon_client::widgets::request_cursor(cursor);
            }
            self.component_hover_effect(batch, &style, (mx, my));
        }
    }
}
/// A lectern, or a content block templated on it.
pub(super) fn is_lectern(name: &str) -> bool {
    horizon_client::block_entity_types::factory_acts_as(name) == "minecraft:lectern"
}
/// `LecternBlock.getAnalogOutputSignal` and
/// `LecternBlockEntity.getRedstoneSignal`: the state's `has_book` gates the
/// answer, and an entity with no book reads 14 (a page count of 0 is a page
/// progress of 1.0 with no book to add).
pub(super) fn lectern_signal(
    world: &horizon_client::world::World,
    registry: &horizon_world::registry::BlockRegistry,
    state: BlockStateId,
    pos: BlockPos,
) -> Option<i32> {
    let s = registry.state(state)?;
    if !is_lectern(&s.name) {
        return None;
    }
    if s.properties.get("has_book").is_none_or(|v| v != "true") {
        return Some(0);
    }
    match world.block_entities.get(&(pos.x, pos.y, pos.z)) {
        Some(BlockEntity::Lectern(l)) => Some(l.book.as_ref().map_or(14, |b| {
            let data = b.data();
            let count = data
                .and_then(|d| d.written.as_ref().map(|w| w.pages.len()))
                .or_else(|| data.map(|d| d.writable_pages.len()))
                .unwrap_or(0)
                .max(1);
            let f = if count > 1 {
                l.page as f32 / (count - 1) as f32
            } else {
                1.0
            };
            // `LecternBlockEntity.hasBook`: a `written_book_content` or
            // `writable_book_content` component, not just any stack. A book
            // item carries its content by default, so its id counts too.
            let has_book = matches!(
                &*b.item,
                "minecraft:writable_book" | "minecraft:written_book"
            ) || data
                .is_some_and(|d| d.written.is_some() || !d.writable_pages.is_empty());
            (f * 14.0).floor() as i32 + i32::from(has_book)
        })),
        _ => None,
    }
}

/// `BookEditScreen.eraseEmptyTrailingPages`: every empty page at the end
/// goes, the last one too, so a blank book saves with no pages.
fn erase_empty_trailing_pages(pages: &mut Vec<String>) {
    while pages.last().is_some_and(String::is_empty) {
        pages.pop();
    }
}

#[cfg(test)]
mod erase_trailing_pages_tests {
    use super::erase_empty_trailing_pages;

    /// Done keeps the empty pages between written ones and erases the rest,
    /// down to no pages at all for a blank book.
    #[test]
    fn done_erases_every_trailing_empty_page() {
        let mut pages = vec![
            "a".to_owned(),
            String::new(),
            "b".into(),
            String::new(),
            String::new(),
        ];
        erase_empty_trailing_pages(&mut pages);
        assert_eq!(pages, ["a", "", "b"]);
        let mut blank = vec![String::new(), String::new()];
        erase_empty_trailing_pages(&mut blank);
        assert!(blank.is_empty(), "a blank book kept {blank:?}");
    }
}

#[cfg(test)]
mod title_box_tests {
    use super::book_title_box;

    /// `BookSignScreen` sets its 15 character title box centred and unbordered.
    #[test]
    fn the_sign_title_box_is_centred() {
        let edit = book_title_box();
        assert!(edit.centered);
        assert!(!edit.bordered);
        assert_eq!(edit.max_length, 15);
    }
}
#[cfg(test)]
mod lectern_books_tag_tests {
    use super::super::game_tests::tests::server_game;
    use horizon_client::{containers::BlockEntity, items::ItemStack};

    /// `LecternBlock.useItemOn` checks `ItemTags.LECTERN_BOOKS`; a world's
    /// data pack adds its own book to that tag, and the lectern takes it.
    #[test]
    #[ignore = "daily"]
    fn a_packs_lectern_books_entry_goes_onto_the_lectern() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let dir =
            std::env::temp_dir().join(format!("horizon-lectern-books-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tags = dir.join("datapacks/books/data/minecraft/tags/item");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(
            dir.join("datapacks/books/pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(
            tags.join("lectern_books.json"),
            r#"{"values":["minecraft:written_book","minecraft:writable_book","minecraft:book"]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/books"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir;
        let stack = game.reload_datapacks(false, &[]).unwrap();
        let root = game.options.resources.clone();
        game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;

        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        let key = (8, 64, 8);
        game.world.set(key.0, key.1, key.2, state).unwrap();

        // A book the pack put in the tag is placed; one it did not is not.
        let stone = ItemStack::new("minecraft:stone", 1);
        assert!(!game.use_lectern([8, 64, 8], Some(&stone)));
        let book = ItemStack::new("minecraft:book", 1);
        assert!(
            game.use_lectern([8, 64, 8], Some(&book)),
            "the pack's `#minecraft:lectern_books` entry was refused"
        );
        let Some(BlockEntity::Lectern(lectern)) = game.world.block_entities.get(&key) else {
            panic!("no lectern block entity");
        };
        assert_eq!(
            lectern.book.as_ref().map(|b| &*b.item),
            Some("minecraft:book")
        );
    }
}

#[cfg(test)]
mod page_turn_sound_tests {
    use super::{BookScreen, Game};
    use crate::game::game_tests::tests::server_game;
    use horizon_client::text::Text;

    /// `PageButton.playDownSound`: `SimpleSoundInstance.forUI(BOOK_PAGE_TURN,
    /// 1.0F)`, a relative sound on the UI source at 0.25 volume, not a Players
    /// one at full volume.
    #[test]
    #[ignore = "daily"]
    fn a_book_page_button_turns_on_the_ui_source() {
        let mut resources = None;
        let mut game: Game<'_> = server_game(&mut resources);
        game.audio.engine.loaded = true;
        game.audio.engine.registry.add_file(
            "minecraft",
            br#"{"item.book.page_turn": {"sounds": ["page"]}}"#,
            &|_, _| true,
        );
        game.book = Some(BookScreen::View {
            pages: vec![Text::literal("one"), Text::literal("two")],
            page: 0,
            lectern: None,
        });
        game.turn_page(true);
        let turn = (0..=64u64)
            .filter_map(|id| game.audio.engine.instance(id))
            .find(|i| i.identifier == "minecraft:item.book.page_turn")
            .expect("the page button plays the page turn");
        assert_eq!(horizon_client::settings::SOUND_SOURCES[turn.source], "ui");
        assert_eq!((turn.volume, turn.pitch), (0.25, 1.0));
        assert!(turn.relative);
    }
}

#[cfg(test)]
#[path = "tests/book_escape_tests.rs"]
mod book_escape_tests;

#[cfg(test)]
#[path = "tests/book_target_draw_tests.rs"]
mod book_target_draw_tests;

#[cfg(test)]
#[path = "tests/lectern_tests.rs"]
mod lectern_tests;

#[cfg(test)]
mod lectern_signal_tests {
    use super::super::game_tests::tests::server_game;
    use super::lectern_signal;
    use horizon_client::{
        containers::{BlockEntity, Lectern},
        item_data::WrittenBook,
        items::ItemStack,
    };
    use horizon_core::{nbt::Tag, position::BlockPos};
    use horizon_world::level::LevelAccess;
    use horizon_world::registry::BlockStateId;

    fn signal(
        game: &mut super::Game<'_>,
        has_book: bool,
        book: Option<ItemStack>,
        page: i32,
    ) -> i32 {
        let key = (8, 64, 8);
        let registry = &game.pack.assets.registry;
        let default = registry.default_state("minecraft:lectern").unwrap();
        let mut state = registry.state(default).unwrap().clone();
        state
            .properties
            .insert("has_book".into(), has_book.to_string());
        let state: BlockStateId = registry.id(&state).unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        game.world
            .block_entities
            .insert(key, BlockEntity::Lectern(Lectern { book, page }));
        let pos = BlockPos::new(key.0, key.1, key.2);
        lectern_signal(&game.world, registry, state, pos).unwrap()
    }

    /// `LecternBlock.getAnalogOutputSignal` reads the block entity only while
    /// the state's `HAS_BOOK` is true.
    #[test]
    #[ignore = "daily"]
    fn a_lectern_without_the_has_book_state_feeds_no_comparator() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let key = (8, 64, 8);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        game.world.block_entities.insert(
            key,
            BlockEntity::Lectern(Lectern {
                book: Some(ItemStack::new("minecraft:writable_book", 1)),
                page: 0,
            }),
        );
        let signal = |game: &mut super::Game<'_>, state| {
            game.with_level(|_, level, _| {
                level.block_entity_analog_signal(
                    BlockPos::new(key.0, key.1, key.2),
                    state,
                    horizon_core::geometry::Direction::North,
                )
            })
        };
        assert_eq!(
            signal(&mut game, state),
            0,
            "the block state says the lectern holds no book"
        );
        let registry = &game.pack.assets.registry;
        let mut with_book = registry.state(state).unwrap().clone();
        with_book
            .properties
            .insert("has_book".into(), "true".into());
        let with_book = registry.id(&with_book).unwrap();
        game.world.set(key.0, key.1, key.2, with_book).unwrap();
        assert_eq!(
            signal(&mut game, with_book),
            15,
            "with HAS_BOOK the book's page signal"
        );
    }

    /// `LecternBlock.getAnalogOutputSignal` asks for the state's `HAS_BOOK`
    /// first, so a lectern without it reads 0 whatever its block entity holds;
    /// with it, `LecternBlockEntity.getRedstoneSignal` is `floor(page /
    /// (pageCount - 1) * 14) + (hasBook() ? 1 : 0)`. `hasBook()` asks for a
    /// book-content component, so a stack that only sits in the lectern (a
    /// non-book item a command left in `Book`) reads 14, not the book's 15.
    /// An entity with no book at all reads 14 too: a page count of 0 is a page
    /// progress of 1.0 with no book to add.
    #[test]
    #[ignore = "daily"]
    fn a_lecterns_signal_adds_one_only_for_a_book() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let writable = Some(ItemStack::new("minecraft:writable_book", 1));
        let mut written = ItemStack::new("minecraft:written_book", 1);
        written.data_mut().written = Some(WrittenBook {
            title: "T".into(),
            author: "A".into(),
            pages: vec!["one".into(), "two".into()],
            ..Default::default()
        });
        // `has_book=false`: no signal, whatever the block entity holds.
        assert_eq!(signal(&mut game, false, None, 0), 0);
        assert_eq!(
            signal(&mut game, false, writable.clone(), 0),
            0,
            "state denies"
        );
        // `has_book=true`, an entity with no book: page progress 1.0.
        assert_eq!(signal(&mut game, true, None, 0), 14, "no book");
        let stone = Some(ItemStack::new("minecraft:stone", 1));
        assert_eq!(signal(&mut game, true, stone, 0), 14, "no book content");
        // `writable_book_content` is a writable book's default component.
        assert_eq!(signal(&mut game, true, writable, 0), 15, "a book");
        assert_eq!(
            signal(&mut game, true, Some(written.clone()), 0),
            1,
            "page 0"
        );
        assert_eq!(signal(&mut game, true, Some(written), 1), 15, "last page");
    }

    /// `Player.openItemGui` asks for the content component; only the book and
    /// quill has one by default.
    #[test]
    #[ignore = "daily"]
    fn a_book_without_its_content_opens_no_screen() {
        let mut resources = None;
        let game = server_game(&mut resources);
        let mut written = ItemStack::new("minecraft:written_book", 1);
        assert!(game.book_screen(&written).is_none());
        written.data_mut().written = Some(WrittenBook::default());
        assert!(game.book_screen(&written).is_some());
        let mut writable = ItemStack::new("minecraft:writable_book", 1);
        assert!(game.book_screen(&writable).is_some());
        writable.data_mut().set_other(
            "!minecraft:writable_book_content",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert!(game.book_screen(&writable).is_none());
    }
}
impl BookScreen {
    /// `BookViewScreen.isPauseScreen`: the class inherits `Screen`'s true, so
    /// a book read in hand stops a single-player world. `LecternScreen`
    /// overrides it false, so the same pages read on a lectern leave the
    /// world ticking (its menu is an `AbstractContainerScreen`, which does
    /// not pause either).
    pub(super) fn pauses_world(&self) -> bool {
        !matches!(
            self,
            Self::View {
                lectern: Some(_),
                ..
            }
        )
    }
}

#[cfg(test)]
mod pause_tests {
    use super::BookScreen;
    use horizon_client::{text::Text, ui};

    fn view(lectern: Option<(i32, i32, i32)>) -> BookScreen {
        BookScreen::View {
            pages: Vec::<Text>::new(),
            page: 0,
            lectern,
        }
    }

    #[test]
    fn a_lecterns_book_does_not_pause_the_world() {
        // BookViewScreen keeps Screen.isPauseScreen's true; LecternScreen
        // overrides it false although both read the same pages.
        assert!(view(None).pauses_world());
        assert!(!view(Some((10, 64, -3))).pauses_world());
    }

    #[test]
    fn a_book_being_edited_or_signed_pauses() {
        // BookEditScreen and BookSignScreen do not override isPauseScreen.
        let edit = |signing| BookScreen::Edit {
            slot: 0,
            pages: Vec::new(),
            page: 0,
            signing,
            title: String::new(),
            title_edit: ui::EditBox::new(0.0, 0.0, 0.0, 0.0),
            page_edit: ui::EditBox::new(0.0, 0.0, 0.0, 0.0),
        };
        assert!(edit(false).pauses_world());
        assert!(edit(true).pauses_world());
    }
}

#[cfg(test)]
mod lectern_book_removal_tests {
    use super::*;
    use crate::game::game_tests::tests::server_game;

    /// `LecternBlock.resetBookState`: the book coming off a lectern clears
    /// `has_book` and posts `block_change` at it.
    #[test]
    #[ignore = "daily"]
    fn a_lectern_book_removal_posts_block_change() {
        let mut game_resources = None;
        let mut game = server_game(&mut game_resources);
        let key = (2, 4, 3);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        game.world.block_entities.insert(
            key,
            BlockEntity::Lectern(Lectern {
                book: Some(ItemStack::new("minecraft:written_book", 1)),
                page: 0,
            }),
        );
        game.set_lectern_property(key, "has_book", true);
        crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));

        game.reset_lectern_book_state(key, false, None);

        let has_book = game
            .pack
            .assets
            .registry
            .state(game.world.block(key.0, key.1, key.2))
            .and_then(|s| s.properties.get("has_book").cloned());
        assert_eq!(
            has_book.as_deref(),
            Some("false"),
            "the lectern has no book"
        );
        crate::game::sculk::TEST_POSTED_EVENTS.with(|e| {
            assert!(
                e.borrow().as_ref().unwrap().contains(&(
                    "minecraft:block_change",
                    [2.5, 4.5, 3.5],
                    None
                )),
                "{:?}",
                e.borrow()
            );
        });
    }
}

#[cfg(test)]
mod lectern_reach_tests {
    use crate::game::game_tests::tests::server_game;
    use horizon_client::{
        containers::{BlockEntity, Lectern},
        items::ItemStack,
        motion::PlayerMotion,
    };
    use horizon_core::geometry::Vec3;

    /// `LecternMenu.stillValid` -> `Container.stillValidBlockEntity`: the open
    /// lectern screen closes once the player is out of the interaction range
    /// (with vanilla's four-block buffer), as the guest path already does.
    #[test]
    #[ignore = "daily"]
    fn a_lectern_screen_closes_out_of_reach() {
        let mut game_resources = None;
        let mut game = server_game(&mut game_resources);
        game.player = Some(
            PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).expect("a player position"),
        );
        let key = (8, 64, 8);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        game.world.block_entities.insert(
            key,
            BlockEntity::Lectern(Lectern {
                book: Some(ItemStack::new("minecraft:writable_book", 1)),
                page: 0,
            }),
        );
        assert!(game.open_lectern([8, 64, 8], true));
        assert!(game.book.is_some(), "the lectern screen opened");

        game.tick_lecterns();
        assert!(game.book.is_some(), "the player is within reach");

        game.player.as_mut().unwrap().position = Vec3::new(30.0, 64.0, 10.5);
        game.tick_lecterns();
        assert!(
            game.book.is_none(),
            "the lectern screen stayed open out of reach"
        );
    }
}

#[cfg(test)]
mod sign_tests {
    use super::{BookScreen, book_page_box, book_title_box};

    /// `BookSignScreen`'s constructor sets its title box to `titleValue`, what
    /// Cancel kept; reopening the sign screen shows the title typed before,
    /// not an empty box beside a stale `title`.
    #[test]
    fn the_sign_screen_opens_with_the_title_it_kept() {
        let mut book = BookScreen::Edit {
            slot: 0,
            pages: vec!["page".into()],
            page: 0,
            signing: false,
            title: "My Book".into(),
            title_edit: book_title_box(),
            page_edit: book_page_box(),
        };
        assert_eq!(book_title_value(&book), "");
        book.begin_signing();
        let BookScreen::Edit {
            signing,
            title,
            title_edit,
            ..
        } = &book
        else {
            panic!("the book stays open");
        };
        assert!(signing);
        assert_eq!(title.as_str(), "My Book");
        assert_eq!(title_edit.value, "My Book");
        assert_eq!(title_edit.cursor, 7);
    }

    fn book_title_value(book: &BookScreen) -> String {
        match book {
            BookScreen::Edit { title_edit, .. } => title_edit.value.clone(),
            BookScreen::View { .. } => String::new(),
        }
    }
}

#[cfg(test)]
#[path = "tests/sign_book_tests.rs"]
mod sign_book_tests;

fn link_cursor(style: &horizon_client::text::Style) -> Option<horizon_client::widgets::Cursor> {
    style
        .click
        .is_some()
        .then_some(horizon_client::widgets::Cursor::PointingHand)
}
#[cfg(test)]
mod link_cursor_tests {
    use super::link_cursor;
    use horizon_client::text::{ClickEvent, Style, Text};
    use horizon_client::widgets::Cursor;

    /// `HoveredTextEffects.TOOLTIP_AND_CURSOR`: a clickable word asks for the
    /// pointing hand; a hover event alone only shows its tooltip.
    #[test]
    fn only_a_clickable_book_word_asks_for_the_hand() {
        let link = Style {
            click: Some(ClickEvent::OpenUrl("https://example.com".into())),
            ..Style::default()
        };
        let hover_only = Style {
            hover: Some(std::sync::Arc::new(Text::literal("tip"))),
            ..Style::default()
        };
        assert_eq!(link_cursor(&link), Some(Cursor::PointingHand));
        assert_eq!(link_cursor(&hover_only), None);
    }
}

#[cfg(test)]
mod lectern_page_resolution_tests {
    use super::super::native_machines::tests::server_game;
    use horizon_client::{
        chunk::ChunkExtras,
        containers::{BlockEntity, Lectern},
        item_data::WrittenBook,
        items::ItemStack,
        motion::PlayerMotion,
    };
    use horizon_core::geometry::Vec3;
    use horizon_core::nbt::Tag;
    use std::sync::Arc;

    /// Three component pages: the nearest entity within one block of the
    /// lectern, within three, and a score.
    fn book() -> ItemStack {
        let selector = |range: &str| {
            let raw = format!("@e[distance=..{range}]");
            Tag::compound([("selector", Tag::String(raw.as_str().into()))])
        };
        let score = Tag::compound([(
            "score",
            Tag::compound([
                ("name", Tag::String("Player".into())),
                ("objective", Tag::String("pages".into())),
            ]),
        )]);
        let mut book = ItemStack::new("minecraft:written_book", 1);
        book.data_mut().written = Some(WrittenBook {
            title: "Test".into(),
            author: "Player".into(),
            generation: 0,
            pages: vec![String::new(), String::new(), String::new()],
            page_tags: vec![selector("1"), selector("3"), score],
            ..Default::default()
        });
        book
    }

    /// `LecternBlockEntity.setBook` -> `WrittenBookContent.resolveForItem`:
    /// the pages are resolved once, for `createCommandSourceStack` at the
    /// lectern's centre, so a distance-limited selector reads from the block
    /// and not from the player who put the book there, and a score page
    /// becomes its value. Reading the same book in hand already resolves it
    /// (`Game::resolve_held_book`); the lectern did not.
    #[test]
    #[ignore = "daily"]
    fn a_lectern_resolves_its_books_pages_from_its_own_position() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.set_allow_commands(true);
        game.player = Some(
            PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 10.5)).expect("a player position"),
        );
        let key = (8, 64, 8);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        assert!(game.run_command("scoreboard objectives add pages dummy"));
        assert!(game.run_command("scoreboard players set Player pages 7"));

        assert!(game.use_lectern([8, 64, 8], Some(&book())));

        let Some(BlockEntity::Lectern(l)) = game.world.block_entities.get(&key) else {
            panic!("the book went onto the lectern");
        };
        let written = l
            .book
            .as_ref()
            .and_then(|b| b.data())
            .and_then(|d| d.written.clone())
            .expect("the placed book");
        assert!(written.resolved, "the lectern's book is marked resolved");
        assert_eq!(
            written.pages,
            ["", "Player", "7"],
            "the pages resolve from the lectern (2.2 blocks from the player), not from the reader"
        );

        // A book a save put in a lectern before the resolution ran is resolved
        // the first time the lectern's screen opens, and stored resolved.
        let saved = (10, 64, 8);
        game.world.set(saved.0, saved.1, saved.2, state).unwrap();
        game.world.block_entities.insert(
            saved,
            BlockEntity::Lectern(Lectern {
                book: Some(book()),
                page: 0,
            }),
        );
        assert!(game.open_lectern([10, 64, 8], true));
        let Some(BlockEntity::Lectern(l)) = game.world.block_entities.get(&saved) else {
            panic!("the saved lectern");
        };
        let written = l
            .book
            .as_ref()
            .and_then(|b| b.data())
            .and_then(|d| d.written.clone())
            .expect("the saved book");
        assert!(written.resolved, "opening the lectern resolves its book");
        assert_eq!(written.pages, ["", "Player", "7"]);
    }

    /// `LecternBlockEntity.loadAdditional` -> `resolveBook`: a book a save left
    /// on a lectern resolves its pages with the lectern's own source as its
    /// chunk loads, so a distance-limited selector reads from the block and
    /// not from whoever later opens the screen. Nothing opens it here.
    #[test]
    #[ignore = "daily"]
    fn a_saved_lecterns_book_resolves_when_its_chunk_loads() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.set_allow_commands(true);
        game.player = Some(
            PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 10.5)).expect("a player position"),
        );
        let key = (8, 64, 8);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lectern")
            .unwrap();
        game.world.set(key.0, key.1, key.2, state).unwrap();
        assert!(game.run_command("scoreboard objectives add pages dummy"));
        assert!(game.run_command("scoreboard players set Player pages 7"));

        // The lectern as the save holds it: three component pages, unresolved.
        let saved = horizon_client::save::block_entity_encode::encode(
            key,
            &BlockEntity::Lectern(Lectern {
                book: Some(book()),
                page: 0,
            }),
            "minecraft:lectern",
        );
        let (pos, loaded) =
            horizon_client::save::decode_block_entity(&saved).expect("the saved lectern");
        assert_eq!(pos, key);
        let BlockEntity::Lectern(l) = &loaded else {
            panic!("a lectern");
        };
        assert!(
            !l.book
                .as_ref()
                .and_then(|b| b.data())
                .and_then(|d| d.written.as_ref())
                .expect("the saved book")
                .resolved,
            "the saved book starts unresolved"
        );
        game.world.block_entities.insert(pos, loaded);
        // Its chunk arrives with the save's own block entity NBT beside it.
        let chunk = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
        chunk.saved = Some(Arc::new(ChunkExtras {
            block_entity_sources: vec![(pos, saved)],
            ..ChunkExtras::default()
        }));
        game.world.loaded_chunks.push((0, 0, false));

        game.update_world();

        let Some(BlockEntity::Lectern(l)) = game.world.block_entities.get(&key) else {
            panic!("the loaded lectern");
        };
        let written = l
            .book
            .as_ref()
            .and_then(|b| b.data())
            .and_then(|d| d.written.clone())
            .expect("the loaded book");
        assert!(written.resolved, "loading the chunk resolves the book");
        assert_eq!(
            written.pages,
            ["", "Player", "7"],
            "the pages resolve from the lectern (2.2 blocks from the player), not from the reader"
        );
    }
}

#[cfg(test)]
mod quirk_tests {
    use super::{BookScreen, book_page_box, book_title_box};
    use crate::game::editbox_quirk_tests::{hold_edit_modifier, test_game};
    use winit::keyboard::KeyCode;

    fn edit_book(signing: bool) -> BookScreen {
        let mut title_edit = book_title_box();
        title_edit.set_value("hello world");
        let mut page_edit = book_page_box();
        page_edit.set_value("hello world");
        BookScreen::Edit {
            slot: 0,
            pages: vec!["hello world".to_owned()],
            page: 0,
            signing,
            title: "hello world".to_owned(),
            title_edit,
            page_edit,
        }
    }

    /// `MultilineTextField.keyPressed` word-steps on
    /// `hasControlDownWithQuirk`, so a physically held edit modifier (no
    /// modifiers word bit) deletes the word, where plain Ctrl would delete
    /// one character.
    #[test]
    fn a_word_modifier_backspace_deletes_the_word_on_a_book_page() {
        let mut resources = None;
        let Some(mut game) = test_game(&mut resources) else {
            return;
        };
        game.book = Some(edit_book(false));
        hold_edit_modifier(&mut game);
        game.book_input(Some(KeyCode::Backspace), None);
        let Some(BookScreen::Edit { page_edit, .. }) = &game.book else {
            panic!("the book closed");
        };
        assert_eq!(page_edit.value, "hello ");
    }

    /// `EditBox.keyPressed` on the sign screen's title box, likewise.
    #[test]
    fn a_word_modifier_backspace_deletes_the_word_on_a_book_title() {
        let mut resources = None;
        let Some(mut game) = test_game(&mut resources) else {
            return;
        };
        game.book = Some(edit_book(true));
        hold_edit_modifier(&mut game);
        game.book_input(Some(KeyCode::Backspace), None);
        let Some(BookScreen::Edit { title_edit, .. }) = &game.book else {
            panic!("the book closed");
        };
        assert_eq!(title_edit.value, "hello ");
    }
}
