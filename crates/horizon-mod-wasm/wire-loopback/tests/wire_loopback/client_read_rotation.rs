use super::*;
use mod_api::prelude::{
    ClientSession, ClientViewClientHost, ItemsClientHost, ItemsHost, ServicesClientHost,
};
use mod_api::{
    ClientDialogInput, ClientDialogInputKind, ClientDialogView, Hand, ItemStack, ItemUse,
    LocalRotationError, Text, TextFormError,
};
use std::cell::Cell;

struct Client {
    world: Cell<bool>,
    look: Cell<(f32, f32)>,
}
impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client, except(items));
// These are boundary reply fixtures, not an implementation of the game's name resolver.
impl ItemsHost for Client {
    fn hover_name_text(&self, stack: &ItemStack) -> Result<Text, TextFormError> {
        match stack.count() {
            1 => Ok(Text::translate("block.minecraft.stone", vec![])),
            2 => Ok(Text::literal("Named stone")),
            _ => Err(TextFormError::Malformed),
        }
    }
}
impl ItemsClientHost for Client {
    fn hover_name(&self, stack: &ItemStack) -> String {
        match stack.count() {
            1 => "Stone".into(),
            2 => "Named stone".into(),
            _ => String::new(),
        }
    }
}
impl mod_api::ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(client_view, services, items));
impl ServicesClientHost for Client {
    fn client_session(&self) -> &dyn ClientSession {
        self
    }
}
const HIDDEN_SENDER: u128 = 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef;

impl ClientSession for Client {
    fn should_hide_messages_from(&self, sender: u128) -> Option<bool> {
        self.world.get().then_some(sender == HIDDEN_SENDER)
    }
    fn client_latency(&self) -> Option<u32> {
        self.world.get().then_some(87)
    }
    fn client_server_brand(&self) -> Option<String> {
        self.world.get().then(|| "Paper".into())
    }
    fn client_dialog_view(&self) -> Option<ClientDialogView> {
        Some(ClientDialogView::new(
            Text::literal("Login"),
            vec![Text::literal("Enter your password")],
            vec![ClientDialogInput::new(
                "password".into(),
                Text::literal("Password"),
                ClientDialogInputKind::Text,
            )],
            vec![Text::literal("Log in"), Text::literal("Cancel")],
        ))
    }
}
impl ClientViewClientHost for Client {
    fn local_item_use(&self) -> Option<ItemUse> {
        self.world.get().then(|| ItemUse::new(Hand::Main, 7, 71993))
    }
    fn jump_riding_scale(&self) -> f32 {
        if self.world.get() { 0.6 } else { 0.0 }
    }
    fn mining_destroy_delay(&self) -> u32 {
        if self.world.get() { 5 } else { 0 }
    }
    fn crosshair_living(&self) -> bool {
        self.world.get()
    }
    fn set_local_rotation(&mut self, yaw: f32, pitch: f32) -> Result<(), LocalRotationError> {
        if !self.world.get() {
            return Err(LocalRotationError::NoWorld);
        }
        if !yaw.is_finite() || !pitch.is_finite() {
            return Err(LocalRotationError::NotFinite);
        }
        self.look.set((yaw, (pitch % 360.0).clamp(-90.0, 90.0)));
        Ok(())
    }
}

#[test]
fn client_reads_and_rotation_keep_literal_values_across_the_host_call() {
    // The generated `serve` dispatch has a very large debug frame; give it a roomy stack.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(client_reads_and_rotation_body)
        .unwrap()
        .join()
        .unwrap();
}

fn client_reads_and_rotation_body() {
    install_counter();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut client = Client {
        world: Cell::new(true),
        look: Cell::new((0.0, 0.0)),
    };
    let mut frame = boundary::Frame::default();
    frame.set_client_host_mut(&mut client);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: the client and its frame outlive this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    for (count, expected) in [(1, "Stone"), (2, "Named stone"), (3, "")] {
        let stack = ItemStack::new(REGISTERED_ITEM.get().unwrap(), count).unwrap();
        assert_eq!(guest::Guest.hover_name(&stack), expected);
    }
    for (count, expected) in [
        (1, Ok(Text::translate("block.minecraft.stone", vec![]))),
        (2, Ok(Text::literal("Named stone"))),
        (3, Err(TextFormError::Malformed)),
    ] {
        let stack = ItemStack::new(REGISTERED_ITEM.get().unwrap(), count).unwrap();
        assert_eq!(guest::Guest.hover_name_text(&stack), expected);
    }
    assert_eq!(
        guest::Guest.client_dialog_view(),
        Some(ClientDialogView::new(
            Text::literal("Login"),
            vec![Text::literal("Enter your password")],
            vec![ClientDialogInput::new(
                "password".into(),
                Text::literal("Password"),
                ClientDialogInputKind::Text,
            )],
            vec![Text::literal("Log in"), Text::literal("Cancel")],
        ))
    );
    let session = guest::Guest.client_session();
    assert_eq!(session.should_hide_messages_from(HIDDEN_SENDER), Some(true));
    assert_eq!(
        session.should_hide_messages_from(HIDDEN_SENDER ^ (1 << 127)),
        Some(false)
    );
    assert_eq!(guest::Guest.client_latency(), Some(87));
    assert_eq!(guest::Guest.client_server_brand().as_deref(), Some("Paper"));
    assert_eq!(
        guest::Guest.local_item_use(),
        Some(ItemUse::new(Hand::Main, 7, 71993))
    );
    assert_eq!(guest::Guest.jump_riding_scale(), 0.6);
    assert_eq!(guest::Guest.mining_destroy_delay(), 5);
    assert!(guest::Guest.crosshair_living());
    assert_eq!(guest::Guest.set_local_rotation(450.0, 100.0), Ok(()));
    assert_eq!(client.look.get(), (450.0, 90.0));
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            guest::Guest.set_local_rotation(invalid, 0.0),
            Err(LocalRotationError::NotFinite)
        );
        assert_eq!(client.look.get(), (450.0, 90.0));
    }
    client.world.set(false);
    assert_eq!(session.should_hide_messages_from(HIDDEN_SENDER), None);
    assert_eq!(guest::Guest.client_latency(), None);
    assert_eq!(guest::Guest.client_server_brand(), None);
    assert_eq!(guest::Guest.local_item_use(), None);
    assert_eq!(guest::Guest.jump_riding_scale(), 0.0);
    assert_eq!(guest::Guest.mining_destroy_delay(), 0);
    assert!(!guest::Guest.crosshair_living());
    assert_eq!(
        guest::Guest.set_local_rotation(0.0, 0.0),
        Err(LocalRotationError::NoWorld)
    );
    assert_eq!(client.look.get(), (450.0, 90.0));
    guest::set_transport(None);
}
