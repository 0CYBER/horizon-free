//! The recipe owner, opaque value and full grid survive generated resource dispatch.
use super::*;
use mod_api::{CraftingGrid, CraftingRecipeHandler, CraftingRecipeValue};
struct Diagonal;
impl CraftingRecipeHandler for Diagonal {
    fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String> {
        if json == r#"{"count":3}"# {
            Ok(CraftingRecipeValue::new(vec![3, 0, 0, 0]))
        } else {
            Err("count must be 3".into())
        }
    }
    fn write(&self, value: &CraftingRecipeValue) -> Result<String, String> {
        assert_eq!(value.bytes, [3, 0, 0, 0]);
        Ok(r#"{"count":3}"#.into())
    }
    fn matches(&self, value: &CraftingRecipeValue, grid: CraftingGrid) -> bool {
        value.bytes == [3, 0, 0, 0]
            && grid.width == 3
            && grid.height == 3
            && grid
                .cells
                .iter()
                .enumerate()
                .all(|(i, c)| c.is_some() == [0, 4, 8].contains(&i))
    }
    fn assemble(&self, _: &CraftingRecipeValue, _: CraftingGrid) -> Option<mod_api::ItemStack> {
        mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 3)
    }
    fn remaining_items(
        &self,
        _: &CraftingRecipeValue,
        _: CraftingGrid,
    ) -> Option<Vec<Option<mod_api::ItemStack>>> {
        let mut out = vec![None; 9];
        out[4] = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 1);
        Some(out)
    }
}
#[test]
fn wire_loopback_crafting_kind_owner_value_grid_and_remainders() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    install_counter();
    let mut out = Writer::new();
    {
        let _resources = guest::resource_scope();
        let handler: Arc<dyn CraftingRecipeHandler> = Arc::new(Diagonal);
        out.put(&handler);
    }
    assert_eq!(out.error(), None);
    let module = WasmMod {
        group: 0,
        subscribed: &[],
        listeners: &[],
        corrupt: false,
    };
    let mut cx = boundary::Cx::default();
    cx.module = &module;
    let _resources = unsafe { boundary::resource_scope(&mut cx, true) };
    let handler = Reader::decode::<Arc<dyn CraftingRecipeHandler>>(out.bytes()).unwrap();
    let value = handler.decode(r#"{"count":3}"#).unwrap();
    assert_eq!(value.bytes, [3, 0, 0, 0]);
    assert_eq!(handler.write(&value).unwrap(), r#"{"count":3}"#);
    let key = REGISTERED_ITEM.get().unwrap();
    let mut cells = vec![None; 9];
    for i in [0, 4, 8] {
        cells[i] = mod_api::ItemStack::new(key, 2);
    }
    let grid = CraftingGrid::new(3, 3, cells).unwrap();
    assert!(handler.matches(&value, grid.clone()));
    assert_eq!(
        handler.assemble(&value, grid.clone()),
        mod_api::ItemStack::new(key, 3)
    );
    let mut expected = vec![None; 9];
    expected[4] = mod_api::ItemStack::new(key, 1);
    assert_eq!(handler.remaining_items(&value, grid), Some(expected));
    assert_eq!(handler.decode("{"), Err("count must be 3".into()));
}

mod context_aware {
    use super::*;
    use mod_api::{
        CraftingGrid, CraftingRecipeHandlerV2, CraftingRecipeValue, CraftingRemainders,
        LoopContext, LoopSide,
    };
    struct Diagonal;
    impl CraftingRecipeHandlerV2 for Diagonal {
        fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String> {
            if json == r#"{"count":3}"# {
                Ok(CraftingRecipeValue::new(vec![3, 0, 0, 0]))
            } else {
                Err("count must be 3".into())
            }
        }
        fn write(&self, value: &CraftingRecipeValue) -> Result<String, String> {
            assert_eq!(value.bytes, [3, 0, 0, 0]);
            Ok(r#"{"count":3}"#.into())
        }
        fn matches(
            &self,
            context: &dyn LoopContext,
            value: &CraftingRecipeValue,
            grid: CraftingGrid,
        ) -> bool {
            let key = REGISTERED_ITEM.get().unwrap();
            let tag =
                mod_api::__private::tag_key(&mod_api::Identifier::parse("test:diag").unwrap())
                    .unwrap();
            context.is_in_tag(key, tag) == Some(true)
                && context.item_count(tag) == Some(1)
                && context.item_at(tag, 0) == Some(key)
                && value.bytes == [3, 0, 0, 0]
                && grid.width == 3
                && grid.height == 3
                && grid
                    .cells
                    .iter()
                    .enumerate()
                    .all(|(i, c)| c.is_some() == [0, 4, 8].contains(&i))
        }
        fn assemble(
            &self,
            context: &dyn LoopContext,
            _: &CraftingRecipeValue,
            _: CraftingGrid,
        ) -> Option<mod_api::ItemStack> {
            let tag =
                mod_api::__private::tag_key(&mod_api::Identifier::parse("test:diag").unwrap())?;
            let key = context.item_at(tag, 0)?;
            mod_api::ItemStack::new(key, 3)
        }
        fn remaining_items(
            &self,
            context: &dyn CraftingRemainders,
            _: &CraftingRecipeValue,
            _: CraftingGrid,
        ) -> Option<Vec<Option<mod_api::ItemStack>>> {
            let mut out = vec![None; 9];
            out[0] = context.default_remainder(0);
            out[4] = mod_api::ItemStack::new(REGISTERED_ITEM.get().unwrap(), 1);
            Some(out)
        }
    }
    struct TestRemainders {
        key: mod_api::ItemKey,
        tag: mod_api::TagKey,
    }
    impl LoopContext for TestRemainders {
        fn mod_recipe_property_contains(&self, _: &str, _: mod_api::ItemKey) -> bool {
            false
        }
        fn side(&self) -> LoopSide {
            LoopSide::Server
        }
        fn registry(&self, _: &str) -> Option<Arc<[String]>> {
            None
        }
        fn setting(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn mods(&self) -> mod_api::LoadedMods {
            unreachable!("mods not read by test")
        }
        fn is_in_tag(&self, item: mod_api::ItemKey, tag: mod_api::TagKey) -> Option<bool> {
            Some(item == self.key && tag == self.tag)
        }
        fn item_count(&self, tag: mod_api::TagKey) -> Option<usize> {
            Some(usize::from(tag == self.tag))
        }
        fn item_at(&self, tag: mod_api::TagKey, index: usize) -> Option<mod_api::ItemKey> {
            (tag == self.tag && index == 0).then_some(self.key)
        }
    }
    impl CraftingRemainders for TestRemainders {
        fn default_remainder(&self, cell: usize) -> Option<mod_api::ItemStack> {
            if cell == 0 {
                let mut stack = mod_api::ItemStack::new(self.key, 1)?;
                stack.set_damage(7);
                Some(stack)
            } else {
                None
            }
        }
    }
    #[test]
    fn wire_loopback_crafting_kind_owner_value_grid_and_remainders() {
        mod_api::__private::initialize().unwrap();
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        install_counter();
        let mut out = Writer::new();
        {
            let _resources = guest::resource_scope();
            let handler: Arc<dyn CraftingRecipeHandlerV2> = Arc::new(Diagonal);
            out.put(&handler);
        }
        assert_eq!(out.error(), None);
        let module = WasmMod {
            group: 0,
            subscribed: &[],
            listeners: &[],
            corrupt: false,
        };
        let mut cx = boundary::Cx::default();
        cx.module = &module;
        let _resources = unsafe { boundary::resource_scope(&mut cx, true) };
        let handler = Reader::decode::<Arc<dyn CraftingRecipeHandlerV2>>(out.bytes()).unwrap();
        let value = handler.decode(r#"{"count":3}"#).unwrap();
        assert_eq!(value.bytes, [3, 0, 0, 0]);
        assert_eq!(handler.write(&value).unwrap(), r#"{"count":3}"#);
        let key = REGISTERED_ITEM.get().unwrap();
        let tag =
            mod_api::__private::tag_key(&mod_api::Identifier::parse("test:diag").unwrap()).unwrap();
        let ctx = TestRemainders { key, tag };
        let mut cells = vec![None; 9];
        for i in [0, 4, 8] {
            cells[i] = mod_api::ItemStack::new(key, 2);
        }
        let grid = CraftingGrid::new(3, 3, cells).unwrap();
        assert!(handler.matches(&ctx, &value, grid.clone()));
        assert_eq!(
            handler.assemble(&ctx, &value, grid.clone()),
            mod_api::ItemStack::new(key, 3)
        );
        let mut expected = vec![None; 9];
        let mut damaged = mod_api::ItemStack::new(key, 1).unwrap();
        damaged.set_damage(7);
        expected[0] = Some(damaged);
        expected[4] = mod_api::ItemStack::new(key, 1);
        assert_eq!(handler.remaining_items(&ctx, &value, grid), Some(expected));
        assert_eq!(handler.decode("{"), Err("count must be 3".into()));
    }
}
