/// Moves the stack and lets the click pass: nothing of it may be left for the next Part.
struct MovesAndDeclines;
/// Takes the click, and says what it was asked with.
struct Takes(Arc<Mutex<Vec<Asked>>>);
type Asked = ([i32; 3], usize, usize, Vec<i32>, Option<u32>);

impl BlockPart for MovesAndDeclines {
    fn block_subscribed(&self) -> &'static [Option<HookId>] {
        &[]
    }
}
impl BlockEntityPart for MovesAndDeclines {
    fn block_entity_subscribed(&self) -> &'static [Option<HookId>] {
        &[]
    }
    fn menu_quick_move_v2(
        &self,
        _: &mut dyn ServerHost,
        event: &mut MenuQuickMoveV2Event<'_>,
    ) -> Flow {
        event.entity.data.push(64);
        *event.stack = None;
        (event.pos, event.container_slots, event.slot) = ([0; 3], 0, 0);
        Flow::Continue
    }
}
impl BlockPart for Takes {
    fn block_subscribed(&self) -> &'static [Option<HookId>] {
        &[]
    }
}
impl BlockEntityPart for Takes {
    fn block_entity_subscribed(&self) -> &'static [Option<HookId>] {
        &[]
    }
    fn menu_quick_move_v2(
        &self,
        _: &mut dyn ServerHost,
        event: &mut MenuQuickMoveV2Event<'_>,
    ) -> Flow {
        let taken = event.stack.take().map(|stack| stack.count);
        self.0.lock().unwrap().push((
            event.pos,
            event.container_slots,
            event.slot,
            event.entity.data.clone(),
            taken,
        ));
        event.entity.data.push(1);
        Flow::Cancel
    }
}

#[test]
fn a_part_that_declines_a_shift_click_leaves_it_as_it_came() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let ask = |parts: Vec<&'static dyn BlockEntityPart>| {
        install_parts(Parts {
            block_entities: parts,
            ..Parts::default()
        });
        let mut entity = ModBlockEntity::new("machine");
        entity.data = vec![7];
        let mut stack = Some(ItemStack {
            item: "iron".into(),
            count: 64,
        });
        let mut handled = false;
        dispatch_menu_quick_move_v2(
            &mut TestHost,
            [1, 2, 3],
            &mut entity,
            9,
            5,
            &mut stack,
            &mut handled,
        );
        (handled, entity.data, stack.map(|stack| stack.count))
    };
    assert_eq!(
        ask(vec![&MovesAndDeclines, leak(Takes(asked.clone()))]),
        (true, vec![7, 1], None),
        "the second Part's own move stands"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        [([1, 2, 3], 9, 5, vec![7], Some(64))],
        "the second Part is asked with the click as it came"
    );
    assert_eq!(
        ask(vec![&MovesAndDeclines, &MovesAndDeclines]),
        (false, vec![7], Some(64)),
        "a click no Part took changes nothing"
    );
}
