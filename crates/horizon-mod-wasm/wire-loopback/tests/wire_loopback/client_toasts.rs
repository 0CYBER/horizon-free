//! `ToastsClientHost::add_toast` from a wasm mod reaches the client with every
//! field intact, and each named refusal comes back as the native call returns it (#21557).
use super::*;
use mod_api::prelude::*;
use mod_api::{AddToastError, ModToast, Text, TextFormError};
use std::cell::RefCell;

/// A client that records the toasts and refuses these titles.
#[derive(Default)]
struct Client {
    added: RefCell<Vec<ModToast>>,
}
impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl mod_api::ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(toasts));
impl ToastsClientHost for Client {
    fn add_toast(&self, toast: ModToast) -> Result<(), AddToastError> {
        self.added.borrow_mut().push(toast.clone());
        match toast.title {
            t if t == Text::literal("server") => Err(AddToastError::Unavailable),
            t if t == Text::literal("deep") => Err(AddToastError::Text(TextFormError::TooDeep)),
            _ => Ok(()),
        }
    }
}

#[test]
fn a_wasm_mods_toast_reaches_the_client_and_gets_each_refusal_by_name() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut client = Client::default();
    let mut frame = boundary::Frame::default();
    frame.set_client_host_mut(&mut client);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: client and its frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let full = ModToast::new(Text::translate("block.minecraft.oak_log", vec![]))
        .description(Text::literal("line"))
        .display_time(9000)
        .token("download");
    let bare = |title: &str| ModToast::new(Text::literal(title));
    let cases = [
        (full, Ok(())),
        (bare("bare"), Ok(())),
        (bare("server"), Err(AddToastError::Unavailable)),
        (
            bare("deep"),
            Err(AddToastError::Text(TextFormError::TooDeep)),
        ),
    ];
    for (toast, answer) in &cases {
        assert_eq!(guest::Guest.add_toast(toast.clone()), *answer);
    }
    guest::set_transport(None);
    let sent: Vec<_> = cases.into_iter().map(|(toast, _)| toast).collect();
    assert_eq!(*client.added.borrow(), sent);
}
