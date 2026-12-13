//! `ServerGamePacketListenerImpl.signBook`: signing a book and quill keeps
//! every component but its content (`transmuteCopy(Items.WRITTEN_BOOK)`).
use crate::game::game_tests::tests::server_game;
use horizon_client::item_data::parse_stack;

#[test]
#[ignore = "daily"]
fn signing_a_book_keeps_its_other_components() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let book = parse_stack(
        r#"{id:"minecraft:writable_book",count:1,components:{
            "minecraft:custom_name":"Diary",
            "minecraft:lore":[{text:"Kept",color:"gray"}],
            "minecraft:custom_data":{signed_by:"player"},
            "minecraft:repair_cost":3,
            "minecraft:tooltip_display":{hide_tooltip:false},
            "minecraft:writable_book_content":{pages:[{raw:"a page",filtered:"**"}]}
        }}"#,
    )
    .unwrap()
    .unwrap();
    game.inventory[0] = Some(book);

    // Editing sets fresh pages: the filtered wording they replace is gone.
    game.write_book(0, vec!["a page".into()], None);
    let edited = game.inventory[0].as_ref().expect("the edited book");
    let edited = edited.data().expect("the edited pages");
    assert_eq!(edited.writable_pages, ["a page"]);
    assert!(
        edited.writable_filtered().is_empty(),
        "editing clears the filtered text"
    );

    game.write_book(0, vec!["a page".into()], Some("Notes".into()));

    let stack = game.inventory[0].as_ref().expect("the signed book");
    assert_eq!(&*stack.item, "minecraft:written_book");
    let data = stack.data().expect("the kept components");
    assert_eq!(
        data.custom_name_plain().as_deref(),
        Some("Diary"),
        "transmuteCopy keeps custom_name"
    );
    assert!(data.other("minecraft:lore").is_some(), "lore kept");
    assert!(
        data.other("minecraft:custom_data").is_some(),
        "custom_data kept"
    );
    assert_eq!(data.repair_cost, 3, "repair_cost kept");
    assert!(
        data.other("minecraft:tooltip_display").is_some(),
        "tooltip_display kept"
    );
    // Only the content components changed.
    assert!(data.writable_pages.is_empty(), "writable content removed");
    assert!(
        data.writable_filtered().is_empty(),
        "signing clears the filtered text with the writable content"
    );
    let written = data.written.as_ref().expect("written content");
    assert_eq!(written.title, "Notes");
    assert_eq!(written.pages, ["a page"]);
    assert!(
        written.resolved,
        "signBook's WrittenBookContent(..., true) is resolved"
    );
}

/// The Sign button only opens `BookSignScreen`, whose `saveChanges` sends the
/// editor's pages untouched (no `eraseEmptyTrailingPages`): two pages added
/// by paging forward stay in the written book.
#[test]
#[ignore = "daily"]
fn signing_keeps_the_empty_pages_paged_forward() {
    use horizon_client::items::ItemStack;
    use winit::keyboard::KeyCode;

    let mut resources = None;
    let mut game = server_game(&mut resources);
    *game.held_mut() = Some(ItemStack::new("minecraft:writable_book", 1));
    let stack = game.held().expect("a book in hand").clone();
    assert!(game.remote_use_book(&stack), "the editor opened");
    game.book_input(None, Some("hello"));
    game.book_input(Some(KeyCode::PageDown), None);
    game.book_input(Some(KeyCode::PageDown), None);
    game.book_control(Some("sign")).expect("the Sign button");
    game.book_input(None, Some("Notes"));
    game.book_control(Some("sign")).expect("Sign and Close");

    let held = game.held().expect("a book in hand");
    assert_eq!(&*held.item, "minecraft:written_book");
    let written = held.data().and_then(|data| data.written.as_ref());
    let pages = written.map(|book| book.pages.clone()).unwrap_or_default();
    assert_eq!(pages, ["hello", "", ""]);
}
