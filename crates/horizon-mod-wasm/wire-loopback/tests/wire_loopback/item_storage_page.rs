use super::*;
use mod_api::{
    ItemPlace, ItemProviderOf, ItemResource, ItemStack, ItemStorage, ServerHost, StorageError,
    StoragePage, Transaction,
};

thread_local! {
    pub(super) static FORGED_PAGE: std::cell::Cell<Option<Vec<u8>>> = const { std::cell::Cell::new(None) };
}

struct Cell(ItemResource, ItemResource);

impl ItemStorage for Cell {
    fn amount(&self, _: &mut dyn ServerHost, _: &ItemResource) -> Result<u64, StorageError> {
        unreachable!()
    }
    fn space_for(&self, _: &mut dyn ServerHost, _: &ItemResource) -> Result<u64, StorageError> {
        Ok(0)
    }
    fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, _: &ItemResource, _: u64) -> u64 {
        0
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, _: &ItemResource, _: u64) -> u64 {
        0
    }
    fn page(
        &self,
        _: &mut dyn ServerHost,
        cursor: u64,
        page: &mut StoragePage,
    ) -> Result<Option<u64>, StorageError> {
        page.clear();
        if cursor == 0 {
            page.push(self.0.clone(), 41);
            if page.room() == 0 {
                return Ok(Some(1 << 40));
            }
        } else if cursor != 1 << 40 {
            return Err(StorageError::Overflow);
        }
        page.push(self.1.clone(), u64::MAX);
        Ok(None)
    }
}

#[test]
fn a_held_storage_pages_across_wasm_groups() {
    let _phase = enter_world();
    install_counter();
    let mut stack = ItemStack::new(REGISTERED_ITEM.get().unwrap(), 1).unwrap();
    let plain = ItemResource::of(&stack);
    stack.set_damage(11);
    let damaged = ItemResource::of(&stack);
    let cell = Cell(plain.clone(), damaged.clone());
    let provider =
        ItemProviderOf::ItemStorage(Arc::new(move |_: &mut dyn ServerHost, _: &ItemPlace| {
            Some(Box::new(Cell(cell.0.clone(), cell.1.clone())) as Box<dyn ItemStorage>)
        }));
    let mut sent = Writer::new();
    {
        let _scope = guest::resource_scope();
        sent.put(&provider);
    }
    let owner = WasmMod::default();
    let mut cx = Box::new(boundary::Cx::default());
    cx.module = &owner;
    let registered: ItemProviderOf = {
        // SAFETY: the owner and context outlive the synchronous decode.
        let _scope = unsafe { boundary::resource_scope(&mut *cx, true) };
        Reader::decode(sent.bytes()).unwrap()
    };

    struct World;
    impl mod_api::Host for World {}
    mod_api::impl_host_areas!(World);
    impl ServerHost for World {}
    mod_api::impl_server_host_areas!(World);
    let mut world = World;
    let mut frame = boundary::Frame::default();
    frame.set_server_host_mut(&mut world);
    cx.frames.push(frame);
    let consumer = WasmMod {
        group: 1,
        ..Default::default()
    };
    cx.module = &consumer;
    let pointer = &mut *cx as *mut boundary::Cx;
    // SAFETY: both modules, the server and context outlive the synchronous calls.
    let _root = unsafe { boundary::resource_scope(pointer, true) };
    let transport = unsafe { host_dispatch::transport(pointer) };
    let previous = LOOPBACK_TRANSPORT.with(|active| active.borrow_mut().replace(transport.clone()));
    let _restore = TransportScope(previous);
    guest::set_transport(Some(transport));
    sent.clear();
    sent.put(&registered);
    let _scope = guest::resource_scope();
    let ItemProviderOf::ItemStorage(provider) = Reader::decode(sent.bytes()).unwrap() else {
        panic!("expected an item storage provider");
    };
    let mut host = guest::Guest;
    let storage = provider
        .provide(
            &mut host,
            &ItemPlace::PlayerSlot {
                player: 19,
                slot: 3,
            },
        )
        .unwrap();
    let mut page = StoragePage::new(1).unwrap();
    let next = storage.page(&mut host, 0, &mut page).unwrap();
    assert_eq!(next, Some(1 << 40));
    assert_eq!(page.entries(), &[(plain.clone(), 41)]);
    assert_eq!(storage.page(&mut host, next.unwrap(), &mut page), Ok(None));
    assert_eq!(page.entries(), &[(damaged.clone(), u64::MAX)]);
    assert_eq!(
        storage.page(&mut host, 1, &mut page),
        Err(StorageError::Overflow)
    );
    assert!(page.entries().is_empty());
    assert_eq!(page.limit(), 1);

    // A provider reply that widens the caller's StoragePage limit is refused by the host.
    let mut widened = StoragePage::new(2).unwrap();
    widened.push(plain.clone(), 41);
    widened.push(damaged, 1);
    let mut forged = Writer::new();
    forged.put(&Ok::<Option<u64>, StorageError>(None));
    forged.put(&widened);
    FORGED_PAGE.set(Some(forged.into_bytes()));
    let mut keep = StoragePage::new(1).unwrap();
    keep.push(plain.clone(), 7);
    assert!(matches!(
        storage.page(&mut host, 0, &mut keep),
        Err(StorageError::Unavailable { .. })
    ));
    assert_eq!(keep.limit(), 1);
    assert_eq!(keep.entries(), &[(plain, 7)]);
}
