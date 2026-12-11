use super::*;

/// A server hook lends no `tags` frame resource: `host.tags()` reaches the merged-tag service
/// through the host the call hands over instead of faulting with `Missing("tags")`.
#[test]
fn server_hook_reaches_tags_through_its_host() {
    use mod_api::ServerHost;
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    struct Shovels;
    impl mod_api::Tags for Shovels {
        fn key(&self, id: &mod_api::Identifier) -> Option<mod_api::TagKey> {
            mod_api::__private::tag_key(id)
        }
        fn name(&self, tag: mod_api::TagKey) -> Option<mod_api::Identifier> {
            mod_api::__private::with_tag_name(tag, |name| mod_api::Identifier::parse(name?).ok())
        }
    }
    struct World;
    impl mod_api::Host for World {}
    mod_api::impl_host_areas!(World, except(tags));
    impl mod_api::prelude::TagsHost for World {
        fn tags(&self) -> &dyn mod_api::Tags {
            &Shovels
        }
    }
    impl ServerHost for World {}
    mod_api::impl_server_host_areas!(World);
    let mut frame = boundary::Frame::default();
    frame.set_server_host(&World);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let host: &dyn ServerHost = &guest::Guest;
    let shovels = mod_api::Identifier::parse("minecraft:shovels").unwrap();
    let key = host.tags().key(&shovels).expect("the host's tags answer");
    assert_eq!(host.tags().name(key), Some(shovels));
    guest::set_transport(None);
}
