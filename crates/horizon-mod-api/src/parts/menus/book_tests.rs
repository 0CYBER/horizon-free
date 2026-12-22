use super::*;
fn screen(book: &crate::RecipeBookTypeKey) -> crate::Screen {
    crate::Screen {
        width: 176.0,
        height: 166.0,
        slots: vec![
            Some(crate::ScreenSlot {
                position: [8.0, 8.0],
                no_item_icon: None,
            });
            3
        ],
        recipe_book: Some(book.clone()),
        ..Default::default()
    }
}
fn roles() -> crate::RecipeBookLayout {
    crate::RecipeBookLayout::Furnace {
        input: 0,
        fuel: 1,
        result: 2,
    }
}
#[test]
fn registration_refuses_unknown_books_duplicate_menus_and_overlapping_roles() {
    let mut registrar = PartRegistrar::new("demo");
    let book = registrar.recipe_book_type("demo:book").unwrap();
    assert!(
        registrar
            .menu_recipe_book("demo:pot", &book, "demo:cooking", roles(), screen(&book))
            .is_ok()
    );
    assert!(
        registrar
            .menu_recipe_book("demo:pot", &book, "demo:cooking", roles(), screen(&book))
            .is_err()
    );
    assert!(
        registrar
            .menu_recipe_book("other:pot", &book, "demo:cooking", roles(), screen(&book))
            .is_err()
    );
    assert!(
        registrar
            .menu_recipe_book(
                "demo:bad",
                &book,
                "demo:cooking",
                crate::RecipeBookLayout::Stonecutter {
                    input: 0,
                    result: 0
                },
                screen(&book)
            )
            .is_err()
    );
    let unknown = mod_vocab::__private::parts_installation::recipe_book_type("demo:unknown".into());
    assert!(
        registrar
            .menu_recipe_book(
                "demo:unknown",
                &unknown,
                "demo:cooking",
                roles(),
                screen(&book)
            )
            .is_err()
    );
    assert_eq!(registrar.menu_recipe_books.len(), 1);
    assert_eq!(registrar.refused.len(), 4);
    assert_eq!(
        registrar.menu_recipe_books["demo:pot"].screen,
        screen(&book)
    );
}
#[test]
fn missing_nonfinite_and_wrong_book_geometry_refuse_registration() {
    let mut registrar = PartRegistrar::new("demo");
    let book = registrar.recipe_book_type("demo:book").unwrap();
    let mut bad = screen(&book);
    bad.slots[1] = None;
    let error = registrar
        .menu_recipe_book("demo:missing", &book, "demo:cooking", roles(), bad)
        .unwrap_err();
    assert!(error.contains("mod demo menu \"demo:missing\"") && error.contains("slot 1"));
    let mut bad = screen(&book);
    bad.slots[1] = Some(crate::ScreenSlot {
        position: [f32::NAN, 0.0],
        no_item_icon: None,
    });
    assert!(
        registrar
            .menu_recipe_book("demo:nan", &book, "demo:cooking", roles(), bad)
            .unwrap_err()
            .contains("finite")
    );
    let mut bad = screen(&book);
    bad.recipe_book = None;
    assert!(
        registrar
            .menu_recipe_book("demo:wrong", &book, "demo:cooking", roles(), bad)
            .unwrap_err()
            .contains("screen book differs")
    );
    assert!(registrar.menu_recipe_books.is_empty());
    assert_eq!(registrar.refused.len(), 3);
}

struct BackSlot;
impl crate::InventorySlot for BackSlot {
    fn place(
        &self,
        _host: &mut dyn crate::ServerHost,
        _player: crate::PlayerRef,
    ) -> Option<(&'static str, u64)> {
        Some(("demo:places", 1))
    }
    fn may_place(
        &self,
        _host: &dyn crate::Host,
        _player: crate::PlayerRef,
        _stack: &crate::ItemStack,
    ) -> bool {
        true
    }
}

#[test]
fn inventory_slot_registration_requires_owned_unique_names_and_valid_geometry() {
    let mut registrar = PartRegistrar::new("demo");
    let slot = |empty_sprite: Option<&str>| {
        let def = crate::InventorySlotDefinition::new(Arc::new(BackSlot)).with_position([77, -12]);
        match empty_sprite {
            Some(sprite) => def.with_empty_sprite(sprite),
            None => def,
        }
    };
    assert!(
        registrar
            .inventory_slot("demo:back", slot(Some("demo:slot/backpack")))
            .is_ok()
    );
    assert!(
        registrar
            .inventory_slot("demo:back", slot(Some("demo:slot/backpack")))
            .is_err()
    );
    assert!(
        registrar
            .inventory_slot("other:back", slot(Some("demo:slot/backpack")))
            .is_err()
    );
    assert!(registrar.inventory_slot("back", slot(None)).is_err());
    assert!(registrar.inventory_slot("demo:", slot(None)).is_err());
    assert!(
        registrar
            .inventory_slot("demo:bad_sprite", slot(Some("bad_sprite")))
            .is_err()
    );
    assert!(
        registrar
            .inventory_slot("demo:empty_sprite_path", slot(Some("demo:")))
            .is_err()
    );
    assert!(
        registrar
            .inventory_slot("demo:no_sprite", slot(None))
            .is_ok()
    );
    for i in 2..64 {
        assert!(
            registrar
                .inventory_slot(&format!("demo:extra_{i}"), slot(None))
                .is_ok()
        );
    }
    assert!(
        registrar
            .inventory_slot("demo:extra_64", slot(None))
            .is_err()
    );
    assert_eq!(registrar.parts.inventory_slots.len(), 64);
}
