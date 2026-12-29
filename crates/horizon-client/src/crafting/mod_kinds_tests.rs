//! Literal registered-kind fixtures used by crafting menu tests.
use super::*;
use std::sync::Mutex;
type Calls = Arc<Mutex<Vec<Vec<u32>>>>;
struct Kind {
    shape: Option<(u32, u32)>,
    input: mod_api::ItemKey,
    output: mod_api::ItemKey,
    rest: mod_api::ItemKey,
    calls: Calls,
}
impl mod_api::CraftingRecipeKindV2 for Kind {
    type Value = u32;
    fn codec(&self) -> Option<mod_api::CraftingRecipeCodec<u32>> {
        Some(mod_api::CraftingRecipeCodec::wire())
    }
    fn decode(&self, json: &str) -> Result<u32, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        value["rest"]
            .as_u64()
            .filter(|n| *n <= 2)
            .map(|n| n as u32)
            .ok_or("rest must be 0, 1 or 2".into())
    }
    fn write(&self, value: &u32) -> Result<String, String> {
        Ok(format!("{{\"rest\":{value}}}"))
    }
    fn matches(&self, _: &dyn mod_api::LoopContext, _: &u32, grid: CraftingGrid) -> bool {
        if self
            .shape
            .is_some_and(|shape| shape != (grid.width, grid.height))
        {
            return false;
        }
        grid.cells.iter().enumerate().all(|(i, cell)| {
            if i == 0 {
                cell.as_ref().is_some_and(|s| s.item() == self.input)
            } else {
                cell.is_none()
            }
        })
    }
    fn assemble(
        &self,
        _: &dyn mod_api::LoopContext,
        _: &u32,
        _: CraftingGrid,
    ) -> Option<mod_api::ItemStack> {
        mod_api::ItemStack::new(self.output, 3)
    }
    fn remaining_items(
        &self,
        _: &dyn mod_api::CraftingRemainders,
        value: &u32,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<mod_api::ItemStack>>> {
        self.calls.lock().unwrap().push(
            grid.cells
                .iter()
                .map(|s| s.as_ref().map_or(0, |s| s.count()))
                .collect(),
        );
        let mut out = vec![None; grid.cells.len()];
        out[0] = match value {
            1 => mod_api::ItemStack::new(self.input, 1),
            2 => mod_api::ItemStack::new(self.rest, 1),
            _ => None,
        };
        Some(out)
    }
}
struct Mod {
    shape: Option<(u32, u32)>,
    calls: Calls,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Mod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let kind = Kind {
            shape: self.shape,
            input: r.item_key("test:input"),
            output: r.item_key("test:output"),
            rest: r.item_key("test:rest"),
            calls: self.calls.clone(),
        };
        r.register_crafting_recipe_serializer_v2("literal", kind);
    }
}
pub(crate) fn with_recipe(rest: u32, f: impl FnOnce(Recipes, Calls)) {
    with_shape_recipe(rest, None, f);
}
pub(crate) fn with_shape_recipe(
    rest: u32,
    shape: Option<(u32, u32)>,
    f: impl FnOnce(Recipes, Calls),
) {
    let calls: Calls = Default::default();
    let mods = vec![mod_api::ModEntry::new(
        "test",
        Box::new(Mod {
            shape,
            calls: calls.clone(),
        }),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        let entries = [mod_api::ModEntry::new(
            "test",
            Box::new(Mod {
                shape,
                calls: calls.clone(),
            }),
        )];
        mod_platform::__private::part_tests::install_parts_fixture(&entries).unwrap();
        mod_api::__private::resolve_items(["test:input", "test:output", "test:rest"]).unwrap();
        let mut recipes = Recipes::empty();
        recipes.mod_crafting = true;
        recipes.crafting.push((
            "test:literal".into(),
            load(
                "test:literal",
                &serde_json::json!({"type":"test:literal", "rest":rest}),
            )
            .unwrap(),
        ));
        f(recipes, calls);
    });
}
#[test]
fn context_crafting_kinds_still_have_no_numbered_display() {
    with_recipe(0, |_, _| {
        let index = crate::recipe_book::RecipeIndex::load_from_sources(&[(
            "test:literal".into(),
            serde_json::json!({"type":"test:literal", "rest":0}),
        )]);
        assert!(index.special("test:literal"));
        assert_eq!(index.first_display("test:literal"), None);
    });
}

#[test]
fn serializer_refusal_skips_known_recipe_and_unknown_refuses_load() {
    with_recipe(0, |_, _| {
        let mut errors = Vec::new();
        assert!(
            load_reported(
                "test:bad.json",
                &serde_json::json!({"type":"test:literal", "rest":99}),
                &mut |e| errors.push(e)
            )
            .is_none()
        );
        assert_eq!(
            errors,
            ["recipe test:bad.json, crafting kind test:literal: rest must be 0, 1 or 2"]
        );
        let error = recipe_type("test:machine", "test:machine").unwrap_err();
        assert_eq!(
            error,
            "recipe data/test/recipe/machine.json, unregistered recipe serializer test:machine"
        );
    });
}

/// `datapack_sync` selects by recipe type: a vanilla serializer's name selects nothing, so
/// it is named with the type to ask for. Types and names nothing reads are not.
#[test]
fn serializers_asked_for_sync_are_named_with_their_type() {
    let requested = [
        "minecraft:crafting_shaped",
        "minecraft:smelting",
        "minecraft:crafting",
        "minecraft:smithing_transform",
        "othermod:grinding",
    ]
    .map(str::to_owned);
    assert_eq!(
        serializers_asked_as_types(&requested),
        [
            ("minecraft:crafting_shaped", "minecraft:crafting".to_owned()),
            (
                "minecraft:smithing_transform",
                "minecraft:smithing".to_owned()
            ),
        ]
    );
}

#[test]
fn registered_kind_written_value_syncs_only_to_horizon_clients() {
    with_recipe(2, |recipes, _| {
        let Recipe::Mod(recipe) = &recipes.crafting[0].1 else {
            panic!("registered kind");
        };
        assert_eq!(recipe.written().unwrap(), r#"{"rest":2}"#);
        let sources = vec![(
            "test:literal".into(),
            serde_json::json!({"type":"test:literal", "rest":2}),
        )];
        let mut horizon = crate::lan::recipes::PlayerRecipeSync::default();
        horizon.replace(true, vec!["minecraft:crafting".into()], &sources);
        let received: Vec<_> = horizon
            .payloads
            .iter()
            .flat_map(|part| {
                crate::lan::recipes::ContentPart::decode(part)
                    .unwrap()
                    .recipes
            })
            .collect();
        assert_eq!(received, sources);
        let mut vanilla = crate::lan::recipes::PlayerRecipeSync::default();
        vanilla.replace(false, vec!["minecraft:crafting".into()], &sources);
        assert!(vanilla.payloads.is_empty());
    });
}

struct EmptyKind(mod_api::ItemKey);
impl mod_api::CraftingRecipeKindV2 for EmptyKind {
    type Value = ();
    fn codec(&self) -> Option<mod_api::CraftingRecipeCodec<()>> {
        Some(mod_api::CraftingRecipeCodec::wire())
    }
    fn decode(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn write(&self, _: &()) -> Result<String, String> {
        Ok("{}".into())
    }
    fn matches(&self, _: &dyn mod_api::LoopContext, _: &(), grid: CraftingGrid) -> bool {
        grid.width == 2 && grid.height == 2 && grid.cells.iter().all(Option::is_none)
    }
    fn assemble(
        &self,
        _: &dyn mod_api::LoopContext,
        _: &(),
        _: CraftingGrid,
    ) -> Option<mod_api::ItemStack> {
        mod_api::ItemStack::new(self.0, 3)
    }
}
struct EmptyMod;
#[mod_api::__subscriptions]
impl mod_api::Hooks for EmptyMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let key = r.item_key("test:output");
        r.register_crafting_recipe_serializer_v2("empty", EmptyKind(key));
    }
}
#[test]
fn registered_kind_receives_the_full_empty_grid_at_every_match_entry() {
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("test", Box::new(EmptyMod))].into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
                "test",
                Box::new(EmptyMod),
            )])
            .unwrap();
            mod_api::__private::resolve_items(["test:output"]).unwrap();
            let mut recipes = Recipes::empty();
            recipes.mod_crafting = true;
            recipes.crafting.push((
                "test:empty".into(),
                load("test:empty", &serde_json::json!({"type":"test:empty"})).unwrap(),
            ));
            let grid = vec![None; 4];
            let context = crate::test_resources::server_loop_context();
            let (id, output) = recipes.find(context, &grid, 2).unwrap();
            assert_eq!(id, "test:empty");
            assert_eq!(output, ItemStack::new("test:output", 3));
            assert!(recipes.recipe_matches(context, "test:empty", &grid, 2));
            assert_eq!(
                recipes
                    .find_with_dimensions(context, Crafter::NOBODY, &grid, 2, 2, 2, &|_| None)
                    .unwrap()
                    .1,
                ItemStack::new("test:output", 3)
            );
            assert_eq!(
                recipes.remainders(context, "test:empty", &grid, 2, &|_| None),
                [None, None, None, None]
            );
        },
    );
}

#[test]
fn crafting_kind_reads_frozen_tags_and_per_cell_default_remainders() {
    use mod_api::{
        CraftingGrid, CraftingRecipeCodec, CraftingRecipeKindV2, CraftingRemainders, ItemKey,
        ItemStack as ApiStack, LoopContext as ApiLoopContext, TagKey,
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TagAndRemainderKind {
        tag: TagKey,
        output: ItemKey,
        custom_rest: ItemKey,
        remainder_calls: Arc<AtomicUsize>,
    }
    impl CraftingRecipeKindV2 for TagAndRemainderKind {
        type Value = ();
        fn codec(&self) -> Option<CraftingRecipeCodec<()>> {
            Some(CraftingRecipeCodec::wire())
        }
        fn decode(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn write(&self, _: &()) -> Result<String, String> {
            Ok("{}".into())
        }
        fn matches(&self, context: &dyn ApiLoopContext, _: &(), grid: CraftingGrid) -> bool {
            let Some(cell) = grid.cells.first().and_then(Option::as_ref) else {
                return false;
            };
            context.is_in_tag(cell.item(), self.tag) == Some(true)
                && context.item_count(self.tag) == Some(2)
                && context.item_at(self.tag, 0) == Some(cell.item())
        }
        fn assemble(
            &self,
            context: &dyn ApiLoopContext,
            _: &(),
            _: CraftingGrid,
        ) -> Option<ApiStack> {
            let second = context.item_at(self.tag, 1)?;
            assert_ne!(second, self.output);
            ApiStack::new(self.output, 1)
        }
        fn remaining_items(
            &self,
            context: &dyn CraftingRemainders,
            _: &(),
            grid: CraftingGrid,
        ) -> Option<Vec<Option<ApiStack>>> {
            self.remainder_calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!((grid.width, grid.height), (2, 1));
            // Out-of-range cell returns None.
            assert_eq!(context.default_remainder(2), None);
            let mut custom = ApiStack::new(self.custom_rest, 1)?;
            custom.set_damage(4);
            Some(vec![context.default_remainder(0), Some(custom)])
        }
    }
    struct TagMod(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for TagMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let tag =
                mod_api::__private::tag_key(&mod_api::Identifier::parse("test:catalysts").unwrap())
                    .unwrap();
            let output = r.item_key("test:output");
            let custom_rest = r.item_key("test:custom_rest");
            r.register_crafting_recipe_serializer_v2(
                "tagged",
                TagAndRemainderKind {
                    tag,
                    output,
                    custom_rest,
                    remainder_calls: self.0.clone(),
                },
            );
        }
    }
    let remainder_calls = Arc::new(AtomicUsize::new(0));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "test",
            Box::new(TagMod(remainder_calls.clone())),
        )]
        .into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
                "test",
                Box::new(TagMod(remainder_calls.clone())),
            )])
            .unwrap();
            mod_api::__private::resolve_items([
                "test:first",
                "test:second",
                "test:output",
                "test:custom_rest",
                "test:bucket",
            ])
            .unwrap();
            let mut recipes = Recipes::empty();
            recipes.mod_crafting = true;
            recipes.crafting.push((
                "test:tagged".into(),
                load("test:tagged", &serde_json::json!({"type":"test:tagged"})).unwrap(),
            ));
            let mut context = crate::test_resources::server_loop_context().clone();
            let grid = vec![
                Some(ItemStack::new("test:first", 1)),
                Some(ItemStack::new("test:second", 1)),
                None,
                None,
            ];
            // Before item tags are published, tag reads return None and the recipe does not match.
            assert!(
                recipes
                    .find_with_dimensions(&context, Crafter::NOBODY, &grid, 2, 2, 1, &|_| None)
                    .is_none()
            );
            context.set_item_tags(Some(HashMap::from([(
                "test:catalysts".into(),
                vec!["test:first".into(), "test:second".into()],
            )])));
            let (id, out) = recipes
                .find_with_dimensions(&context, Crafter::NOBODY, &grid, 2, 2, 1, &|_| None)
                .unwrap();
            assert_eq!(id, "test:tagged");
            assert_eq!(out, ItemStack::new("test:output", 1));

            let placed = recipes.mod_remainders_rect(&context, id, &grid, (2, 2, 1), &|s| {
                if &*s.item == "test:first" {
                    Some(ItemStack {
                        damage: 9,
                        ..ItemStack::new("test:bucket", 1)
                    })
                } else {
                    None
                }
            });
            assert_eq!(remainder_calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                placed[0].as_ref().map(|s| (&*s.item, s.damage)),
                Some(("test:bucket", 9))
            );
            assert_eq!(
                placed[1].as_ref().map(|s| (&*s.item, s.damage)),
                Some(("test:custom_rest", 4))
            );
            assert_eq!(placed[2], None);
            assert_eq!(placed[3], None);
        },
    );
}
